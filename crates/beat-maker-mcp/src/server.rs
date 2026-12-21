use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use beat_maker_core::{
    Category, ClipId, Command, CommandOutcome, LoopPattern, PatternId, PlacedClip, ProjectState,
    StepNote, Track, TrackId, save_project_json_atomic,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn parse_category(raw: &str) -> Result<Category, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "drums" => Ok(Category::Drums),
        "bass" => Ok(Category::Bass),
        "chords" => Ok(Category::Chords),
        "lead" => Ok(Category::Lead),
        other => Err(format!(
            "unknown category '{other}': expected one of Drums, Bass, Chords, Lead"
        )),
    }
}

fn category_name(cat: Category) -> &'static str {
    match cat {
        Category::Drums => "Drums",
        Category::Bass => "Bass",
        Category::Chords => "Chords",
        Category::Lead => "Lead",
    }
}

fn tool_ok(value: &impl Serialize) -> CallToolResult {
    match serde_json::to_string_pretty(value) {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(err) => tool_err(format!("failed to serialize tool response: {err}")),
    }
}

fn tool_err(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

#[derive(Debug, Serialize)]
struct TrackView {
    id: u32,
    name: String,
    category: &'static str,
    instrument_name: String,
    muted: bool,
    solo: bool,
    volume: f32,
    audible: bool,
}

impl TrackView {
    fn from_track(track: &Track, project: &ProjectState) -> Self {
        Self {
            id: track.id.0,
            name: track.name.clone(),
            category: category_name(track.category),
            instrument_name: track.instrument_name.clone(),
            muted: track.muted,
            solo: track.solo,
            volume: track.volume,
            audible: project.is_track_audible(track.id),
        }
    }
}

#[derive(Debug, Serialize)]
struct PatternView {
    id: u32,
    name: String,
    category: &'static str,
    bars: u32,
    steps_per_bar: u8,
    notes: Vec<StepNote>,
    is_ai_generated: bool,
}

impl From<&LoopPattern> for PatternView {
    fn from(pattern: &LoopPattern) -> Self {
        Self {
            id: pattern.id.0,
            name: pattern.name.clone(),
            category: category_name(pattern.category),
            bars: pattern.bars,
            steps_per_bar: pattern.steps_per_bar,
            notes: pattern.notes.clone(),
            is_ai_generated: pattern.is_ai_generated,
        }
    }
}

#[derive(Debug, Serialize)]
struct ClipView {
    id: u32,
    track_id: u32,
    pattern_id: u32,
    start_bar: u32,
    length_bars: u32,
}

impl From<&PlacedClip> for ClipView {
    fn from(clip: &PlacedClip) -> Self {
        Self {
            id: clip.id.0,
            track_id: clip.track_id.0,
            pattern_id: clip.pattern_id.0,
            start_bar: clip.start_bar,
            length_bars: clip.length_bars,
        }
    }
}

#[derive(Debug, Serialize)]
struct ProjectSummary {
    bpm: u16,
    total_bars: u32,
    loop_enabled: bool,
    soundfont_name: String,
    tracks: Vec<TrackView>,
    patterns: Vec<PatternView>,
    clips: Vec<ClipView>,
}

impl ProjectSummary {
    fn from_project(project: &ProjectState) -> Self {
        Self {
            bpm: project.bpm,
            total_bars: project.total_bars,
            loop_enabled: project.loop_enabled,
            soundfont_name: project.soundfont_name.clone(),
            tracks: project
                .tracks
                .iter()
                .map(|t| TrackView::from_track(t, project))
                .collect(),
            patterns: project.patterns.iter().map(PatternView::from).collect(),
            clips: project.clips.iter().map(ClipView::from).collect(),
        }
    }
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
    #[schemars(description = "16th-note step index (0..steps_per_bar).")]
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

    pub fn shared(state: Arc<Mutex<ProjectState>>, project_path: Option<PathBuf>) -> Self {
        Self {
            state,
            project_path,
            tool_router: Self::tool_router(),
        }
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, ProjectState>, CallToolResult> {
        self.state
            .lock()
            .map_err(|_| tool_err("project state lock is poisoned"))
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
    ) -> Result<(CommandOutcome, ProjectSummary), CallToolResult> {
        let mut state = self.lock_state()?;
        let outcome = state
            .apply(command)
            .map_err(|err| tool_err(err.to_string()))?;
        self.persist_locked(&state)?;
        let summary = ProjectSummary::from_project(&state);
        Ok((outcome, summary))
    }
}

#[tool_router]
impl BeatMakerServer {
    #[tool(
        description = "Get the full project state summary including BPM, bars, loop flag, soundfont, tracks (with audibility), patterns, and placed clips."
    )]
    async fn get_project_state(&self) -> Result<CallToolResult, ErrorData> {
        let state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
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
            Some(raw) => match parse_category(raw) {
                Ok(cat) => Some(cat),
                Err(msg) => return Ok(tool_err(msg)),
            },
            None => None,
        };
        let state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        let patterns: Vec<PatternView> = state
            .patterns
            .iter()
            .filter(|p| filter.is_none_or(|cat| p.category == cat))
            .map(PatternView::from)
            .collect();
        Ok(tool_ok(&patterns))
    }

    #[tool(description = "List all tracks along with mixer state and computed audible flag.")]
    async fn list_tracks(&self) -> Result<CallToolResult, ErrorData> {
        let state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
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
        let state = match self.lock_state() {
            Ok(guard) => guard,
            Err(res) => return Ok(res),
        };
        match state.pattern(PatternId(input.pattern_id)) {
            Some(pattern) => Ok(tool_ok(&PatternView::from(pattern))),
            None => Ok(tool_err(format!("pattern {} not found", input.pattern_id))),
        }
    }

    #[tool(description = "Set the project tempo in BPM (40..=240).")]
    async fn set_bpm(
        &self,
        Parameters(input): Parameters<SetBpmInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::SetBpm(input.bpm)) {
            Ok((_, summary)) => Ok(tool_ok(&serde_json::json!({
                "bpm": summary.bpm,
            }))),
            Err(res) => Ok(res),
        }
    }

    #[tool(description = "Select the active soundfont or built-in synth name.")]
    async fn set_soundfont(
        &self,
        Parameters(input): Parameters<SetSoundFontInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::SelectSoundFont(input.name)) {
            Ok((_, summary)) => Ok(tool_ok(&serde_json::json!({
                "soundfont_name": summary.soundfont_name,
            }))),
            Err(res) => Ok(res),
        }
    }

    #[tool(
        description = "Add a new track to the timeline with the given name, category (Drums, Bass, Chords, Lead), and instrument name."
    )]
    async fn add_track(
        &self,
        Parameters(input): Parameters<AddTrackInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let category = match parse_category(&input.category) {
            Ok(cat) => cat,
            Err(msg) => return Ok(tool_err(msg)),
        };
        match self.apply_and_persist(Command::AddTrack {
            name: input.name,
            category,
            instrument_name: input.instrument_name,
        }) {
            Ok((CommandOutcome::TrackAdded(tid), summary)) => {
                let track = summary.tracks.iter().find(|t| t.id == tid.0);
                Ok(tool_ok(&serde_json::json!({
                    "track_id": tid.0,
                    "track": track,
                })))
            }
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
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

        let (current_muted, current_solo) = match state.track(TrackId(input.track_id)) {
            Some(track) => (track.muted, track.solo),
            None => return Ok(tool_err(format!("track {} not found", input.track_id))),
        };

        if let Some(volume) = input.volume
            && !volume.is_finite()
        {
            return Ok(tool_err(format!("invalid track volume: {volume}")));
        }

        let mut changed = false;
        if let Some(muted) = input.muted
            && muted != current_muted
        {
            if let Err(err) = state.apply(Command::ToggleMute {
                track_id: input.track_id,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }
        if let Some(solo) = input.solo
            && solo != current_solo
        {
            if let Err(err) = state.apply(Command::ToggleSolo {
                track_id: input.track_id,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }
        if let Some(volume) = input.volume {
            if let Err(err) = state.apply(Command::SetTrackVolume {
                track_id: input.track_id,
                volume,
            }) {
                return Ok(tool_err(err.to_string()));
            }
            changed = true;
        }

        if changed && let Err(res) = self.persist_locked(&state) {
            return Ok(res);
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
        let category = match parse_category(&input.category) {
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

        match self.apply_and_persist(Command::CreatePattern {
            name: input.name,
            category,
            bars: input.bars,
            notes,
            is_ai_generated,
        }) {
            Ok((CommandOutcome::PatternCreated(pid), summary)) => {
                let pattern = summary.patterns.iter().find(|p| p.id == pid.0);
                Ok(tool_ok(&serde_json::json!({
                    "pattern_id": pid.0,
                    "pattern": pattern,
                })))
            }
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
    }

    #[tool(description = "Toggle a 16th-note step on or off inside a pattern.")]
    async fn toggle_pattern_step(
        &self,
        Parameters(input): Parameters<TogglePatternStepInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::TogglePatternStep {
            pattern_id: input.pattern_id,
            step: input.step,
            pitch: input.pitch,
        }) {
            Ok((CommandOutcome::StepToggled { pattern_id, active }, _)) => {
                Ok(tool_ok(&serde_json::json!({
                    "pattern_id": pattern_id.0,
                    "step": input.step,
                    "active": active,
                })))
            }
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
    }

    #[tool(
        description = "Place a pattern clip onto a matching-category track at the given 0-based start bar."
    )]
    async fn place_clip(
        &self,
        Parameters(input): Parameters<PlaceClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::PlaceClip {
            track_id: input.track_id,
            pattern_id: input.pattern_id,
            start_bar: input.start_bar,
        }) {
            Ok((CommandOutcome::ClipPlaced(cid), summary)) => {
                let clip = summary.clips.iter().find(|c| c.id == cid.0);
                Ok(tool_ok(&serde_json::json!({
                    "clip_id": cid.0,
                    "clip": clip,
                })))
            }
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
    }

    #[tool(description = "Move an existing clip to a target track and 0-based start bar.")]
    async fn move_clip(
        &self,
        Parameters(input): Parameters<MoveClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::MoveClip {
            clip_id: ClipId(input.clip_id),
            target_track_id: TrackId(input.target_track_id),
            target_start_bar: input.target_start_bar,
        }) {
            Ok((CommandOutcome::ClipMoved(cid), summary)) => {
                let clip = summary.clips.iter().find(|c| c.id == cid.0);
                Ok(tool_ok(&serde_json::json!({
                    "clip_id": cid.0,
                    "clip": clip,
                })))
            }
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
    }

    #[tool(description = "Remove a clip from the timeline by clip ID.")]
    async fn remove_clip(
        &self,
        Parameters(input): Parameters<RemoveClipInput>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.apply_and_persist(Command::RemoveClip {
            clip_id: input.clip_id,
        }) {
            Ok((CommandOutcome::ClipRemoved(cid), _)) => Ok(tool_ok(&serde_json::json!({
                "removed_clip_id": cid.0,
            }))),
            Ok((outcome, _)) => Ok(tool_ok(&outcome)),
            Err(res) => Ok(res),
        }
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
