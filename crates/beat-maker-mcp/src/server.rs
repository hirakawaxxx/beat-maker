use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use beat_maker_core::{
    Category, ClipId, ClipView, Command, CommandOutcome, PatternId, PatternView, PersistenceError,
    ProjectState, ProjectSummary, StepNote, TrackId, TrackView, load_project_json,
    save_project_json_atomic,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn tool_ok(value: &impl Serialize) -> CallToolResult {
    match serde_json::to_string_pretty(value) {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(err) => tool_err(format!("failed to serialize tool response: {err}")),
    }
}

fn tool_err(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListPatternsInput {
    #[schemars(description = "Optional category filter: Drums, Bass, Chords, or Lead.")]
    pub category: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetPatternInput {
    #[schemars(description = "Numeric ID of the pattern to retrieve.")]
    pub pattern_id: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetBpmInput {
    #[schemars(description = "Project tempo in beats per minute (40..=240).")]
    pub bpm: u16,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetSoundFontInput {
    #[schemars(description = "SoundFont filename or built-in synth name.")]
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddTrackInput {
    #[schemars(description = "Display name for the new track (must not be empty).")]
    pub name: String,
    #[schemars(description = "Track category: Drums, Bass, Chords, or Lead.")]
    pub category: String,
    #[schemars(description = "Instrument label shown in the track header.")]
    pub instrument_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetTrackMixerInput {
    #[schemars(description = "Numeric ID of the track to update.")]
    pub track_id: u32,
    #[schemars(description = "Optional desired mute state.")]
    pub muted: Option<bool>,
    #[schemars(description = "Optional desired solo state.")]
    pub solo: Option<bool>,
    #[schemars(description = "Optional track volume (0.0..=1.0, finite).")]
    pub volume: Option<f32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NoteInput {
    #[schemars(description = "16th-note step index (0..steps_per_bar * bars).")]
    pub step: u8,
    #[schemars(description = "MIDI note number (0..=127).")]
    pub pitch: u8,
    #[schemars(description = "MIDI velocity (0..=127).")]
    pub velocity: u8,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreatePatternInput {
    #[schemars(description = "Pattern name (must not be empty).")]
    pub name: String,
    #[schemars(description = "Pattern category: Drums, Bass, Chords, or Lead.")]
    pub category: String,
    #[schemars(description = "Pattern length in bars (1..=8).")]
    pub bars: u32,
    #[schemars(description = "Step notes included in the pattern.")]
    pub notes: Vec<NoteInput>,
    #[schemars(description = "Mark pattern as AI-generated (defaults to true).")]
    pub is_ai_generated: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TogglePatternStepInput {
    #[schemars(description = "Numeric ID of the pattern to edit.")]
    pub pattern_id: u32,
    #[schemars(description = "16th-note step index within the first bar (0..steps_per_bar).")]
    pub step: u8,
    #[schemars(description = "MIDI note pitch to insert when activating the step.")]
    pub pitch: u8,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlaceClipInput {
    #[schemars(description = "Destination track ID (must match the pattern category).")]
    pub track_id: u32,
    #[schemars(description = "Pattern ID to place on the timeline.")]
    pub pattern_id: u32,
    #[schemars(description = "0-based start bar on the timeline.")]
    pub start_bar: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveClipInput {
    #[schemars(description = "ID of the existing clip to move.")]
    pub clip_id: u32,
    #[schemars(description = "Destination track ID (must match the clip's pattern category).")]
    pub target_track_id: u32,
    #[schemars(description = "0-based destination start bar on the timeline.")]
    pub target_start_bar: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RemoveClipInput {
    #[schemars(description = "ID of the clip to remove from the timeline.")]
    pub clip_id: u32,
}

/// Official `rmcp` MCP server exposing `beat-maker-core` read and write tools.
#[derive(Clone)]
pub struct BeatMakerServer {
    state: Arc<Mutex<ProjectState>>,
    project_path: Option<PathBuf>,
    tool_router: ToolRouter<Self>,
}

impl BeatMakerServer {
    pub fn new(state: ProjectState, project_path: Option<PathBuf>) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
            project_path,
            tool_router: Self::tool_router(),
        }
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, ProjectState>, CallToolResult> {
        self.state
            .lock()
            .map_err(|_| tool_err("project state lock is poisoned"))
    }

    fn reload_if_backed(&self, state: &mut ProjectState) -> Result<(), CallToolResult> {
        let Some(path) = &self.project_path else {
            return Ok(());
        };
        match load_project_json(path) {
            Ok(loaded) => {
                *state = loaded;
                Ok(())
            }
            Err(PersistenceError::Io(err)) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(tool_err(format!("failed to reload project file: {err}"))),
        }
    }

    fn persist_locked(&self, state: &ProjectState) -> Result<(), CallToolResult> {
        if let Some(path) = &self.project_path {
            save_project_json_atomic(state, path)
                .map_err(|err| tool_err(format!("failed to persist project file: {err}")))?;
        }
        Ok(())
    }

    fn apply_and_persist(
        &self,
        command: Command,
        build_response: impl FnOnce(&ProjectState, CommandOutcome) -> Value,
    ) -> CallToolResult {
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return res,
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return res;
        }
        let mut candidate = state.clone();
        let outcome = match candidate.apply(command) {
            Ok(outcome) => outcome,
            Err(err) => return tool_err(err.to_string()),
        };
        if let Err(res) = self.persist_locked(&candidate) {
            return res;
        }
        let response = build_response(&candidate, outcome);
        *state = candidate;
        tool_ok(&response)
    }
}

#[tool_router]
impl BeatMakerServer {
    #[tool(
        description = "Get the full project state summary including BPM, bars, loop flag, soundfont, tracks (with audibility), patterns, and placed clips."
    )]
    async fn get_project_state(&self) -> Result<CallToolResult, ErrorData> {
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return Ok(res);
        }
        Ok(tool_ok(&ProjectSummary::from_project(&state)))
    }

    #[tool(
        description = "List loop patterns in the library, optionally filtered by category (Drums, Bass, Chords, or Lead)."
    )]
    async fn list_patterns(
        &self,
        Parameters(input): Parameters<ListPatternsInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let filter = match input.category.as_deref() {
            Some(raw) => match Category::parse_name(raw) {
                Ok(cat) => Some(cat),
                Err(msg) => return Ok(tool_err(msg)),
            },
            None => None,
        };
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return Ok(res);
        }
        let patterns: Vec<PatternView> = state
            .patterns
            .iter()
            .filter(|p| filter.is_none_or(|cat| p.category == cat))
            .map(PatternView::from_pattern)
            .collect();
        Ok(tool_ok(&patterns))
    }

    #[tool(description = "List all tracks along with mixer state and computed audible flag.")]
    async fn list_tracks(&self) -> Result<CallToolResult, ErrorData> {
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return Ok(res);
        }
        let tracks: Vec<TrackView> = state
            .tracks
            .iter()
            .map(|t| TrackView::from_track(t, &state))
            .collect();
        Ok(tool_ok(&tracks))
    }

    #[tool(description = "Get detailed information and notes for a single pattern by ID.")]
    async fn get_pattern(
        &self,
        Parameters(input): Parameters<GetPatternInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return Ok(res);
        }
        match state.pattern(PatternId(input.pattern_id)) {
            Some(pattern) => Ok(tool_ok(&PatternView::from_pattern(pattern))),
            None => Ok(tool_err(format!("pattern {} not found", input.pattern_id))),
        }
    }

    #[tool(description = "Set the project tempo in BPM (40..=240).")]
    async fn set_bpm(
        &self,
        Parameters(input): Parameters<SetBpmInput>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.apply_and_persist(
            Command::SetBpm(input.bpm),
            |state, _| json!({ "bpm": state.bpm }),
        ))
    }

    #[tool(description = "Select the active soundfont or built-in synth name.")]
    async fn set_soundfont(
        &self,
        Parameters(input): Parameters<SetSoundFontInput>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.apply_and_persist(
            Command::SelectSoundFont(input.name),
            |state, _| json!({ "soundfont_name": state.soundfont_name }),
        ))
    }

    #[tool(
        description = "Add a new track to the timeline with the given name, category (Drums, Bass, Chords, Lead), and instrument name."
    )]
    async fn add_track(
        &self,
        Parameters(input): Parameters<AddTrackInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let category = match Category::parse_name(&input.category) {
            Ok(cat) => cat,
            Err(msg) => return Ok(tool_err(msg)),
        };
        Ok(self.apply_and_persist(
            Command::AddTrack {
                name: input.name,
                category,
                instrument_name: input.instrument_name,
            },
            |state, outcome| match outcome {
                CommandOutcome::TrackAdded(tid) => {
                    let track = state.track(tid).map(|t| TrackView::from_track(t, state));
                    json!({
                        "track_id": tid.0,
                        "track": track,
                    })
                }
                other => json!(other),
            },
        ))
    }

    #[tool(description = "Idempotently update a track's mute, solo, and/or volume settings.")]
    async fn set_track_mixer(
        &self,
        Parameters(input): Parameters<SetTrackMixerInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        if let Err(res) = self.reload_if_backed(&mut state) {
            return Ok(res);
        }

        let (current_muted, current_solo) = match state.track(TrackId(input.track_id)) {
            Some(track) => (track.muted, track.solo),
            None => return Ok(tool_err(format!("track {} not found", input.track_id))),
        };

        if let Some(volume) = input.volume
            && !volume.is_finite()
        {
            return Ok(tool_err(format!("invalid track volume: {volume}")));
        }

        let mut candidate = state.clone();
        let mut changed = false;
        if let Some(muted) = input.muted
            && muted != current_muted
        {
            if let Err(err) = candidate.apply(Command::ToggleMute {
                track_id: input.track_id,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }
        if let Some(solo) = input.solo
            && solo != current_solo
        {
            if let Err(err) = candidate.apply(Command::ToggleSolo {
                track_id: input.track_id,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }
        if let Some(volume) = input.volume {
            if let Err(err) = candidate.apply(Command::SetTrackVolume {
                track_id: input.track_id,
                volume,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }

        if changed {
            if let Err(res) = self.persist_locked(&candidate) {
                return Ok(res);
            }
            *state = candidate;
        }

        let track_view = state
            .track(TrackId(input.track_id))
            .map(|t| TrackView::from_track(t, &state));
        Ok(tool_ok(&track_view))
    }

    #[tool(description = "Create a new loop pattern in the library.")]
    async fn create_pattern(
        &self,
        Parameters(input): Parameters<CreatePatternInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let category = match Category::parse_name(&input.category) {
            Ok(cat) => cat,
            Err(msg) => return Ok(tool_err(msg)),
        };
        let notes: Vec<StepNote> = input
            .notes
            .into_iter()
            .map(|n| StepNote {
                step: n.step,
                pitch: n.pitch,
                velocity: n.velocity,
            })
            .collect();
        let is_ai_generated = input.is_ai_generated.unwrap_or(true);

        Ok(self.apply_and_persist(
            Command::CreatePattern {
                name: input.name,
                category,
                bars: input.bars,
                notes,
                is_ai_generated,
            },
            |state, outcome| match outcome {
                CommandOutcome::PatternCreated(pid) => {
                    let pattern = state.pattern(pid).map(PatternView::from_pattern);
                    json!({
                        "pattern_id": pid.0,
                        "pattern": pattern,
                    })
                }
                other => json!(other),
            },
        ))
    }

    #[tool(description = "Toggle a 16th-note step on or off inside a pattern.")]
    async fn toggle_pattern_step(
        &self,
        Parameters(input): Parameters<TogglePatternStepInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let step = input.step;
        Ok(self.apply_and_persist(
            Command::TogglePatternStep {
                pattern_id: input.pattern_id,
                step,
                pitch: input.pitch,
            },
            |_, outcome| match outcome {
                CommandOutcome::StepToggled { pattern_id, active } => json!({
                    "pattern_id": pattern_id.0,
                    "step": step,
                    "active": active,
                }),
                other => json!(other),
            },
        ))
    }

    #[tool(
        description = "Place a pattern clip onto a matching-category track at the given 0-based start bar."
    )]
    async fn place_clip(
        &self,
        Parameters(input): Parameters<PlaceClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.apply_and_persist(
            Command::PlaceClip {
                track_id: input.track_id,
                pattern_id: input.pattern_id,
                start_bar: input.start_bar,
            },
            |state, outcome| match outcome {
                CommandOutcome::ClipPlaced(cid) => {
                    let clip = state.clip(cid).map(ClipView::from_clip);
                    json!({
                        "clip_id": cid.0,
                        "clip": clip,
                    })
                }
                other => json!(other),
            },
        ))
    }

    #[tool(description = "Move an existing clip to a target track and 0-based start bar.")]
    async fn move_clip(
        &self,
        Parameters(input): Parameters<MoveClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.apply_and_persist(
            Command::MoveClip {
                clip_id: ClipId(input.clip_id),
                target_track_id: TrackId(input.target_track_id),
                target_start_bar: input.target_start_bar,
            },
            |state, outcome| match outcome {
                CommandOutcome::ClipMoved(cid) => {
                    let clip = state.clip(cid).map(ClipView::from_clip);
                    json!({
                        "clip_id": cid.0,
                        "clip": clip,
                    })
                }
                other => json!(other),
            },
        ))
    }

    #[tool(description = "Remove a clip from the timeline by clip ID.")]
    async fn remove_clip(
        &self,
        Parameters(input): Parameters<RemoveClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.apply_and_persist(
            Command::RemoveClip {
                clip_id: input.clip_id,
            },
            |_, outcome| match outcome {
                CommandOutcome::ClipRemoved(cid) => json!({
                    "removed_clip_id": cid.0,
                }),
                other => json!(other),
            },
        ))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for BeatMakerServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "beat-maker-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Beat Maker MCP server for reading and editing patterns, tracks, mixer state, and timeline clips.",
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persist_failure_rolls_back_in_memory_state() {
        let dir =
            std::env::temp_dir().join(format!("beat_maker_mcp_rollback_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Point project_path at a directory so atomic rename fails.
        let server = BeatMakerServer::new(ProjectState::demo_preset(), Some(dir.clone()));

        let bpm_res =
            server.apply_and_persist(Command::SetBpm(148), |s, _| json!({ "bpm": s.bpm }));
        assert_eq!(bpm_res.is_error, Some(true));
        assert_eq!(server.state.lock().unwrap().bpm, 120);

        let mixer_res = server
            .set_track_mixer(Parameters(SetTrackMixerInput {
                track_id: 1,
                muted: Some(true),
                solo: Some(true),
                volume: Some(0.25),
            }))
            .await
            .unwrap();
        assert_eq!(mixer_res.is_error, Some(true));
        let guard = server.state.lock().unwrap();
        let track1 = guard.track(TrackId(1)).unwrap();
        assert!(!track1.muted);
        assert!(!track1.solo);
        assert!((track1.volume - 0.85).abs() < f32::EPSILON);

        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
