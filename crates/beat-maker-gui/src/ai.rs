use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use beat_maker_core::{
    Category, ClipId, ClipView, Command, CommandOutcome, PatternId, PatternView, ProjectState,
    ProjectSummary, StepNote, TrackId, TrackView,
};
use iced::futures::SinkExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const MAX_TOOL_STEPS: usize = 8;
const MAX_HISTORY_TURNS: usize = 10;
const CONNECT_TIMEOUT_SECS: u64 = 15;
const REQUEST_TIMEOUT_SECS: u64 = 60;

const SYSTEM_INSTRUCTION: &str = "\
You are the built-in AI assistant inside beat-maker, a loop-based desktop DAW.
You control the project directly through function calls.

Domain rules:
- Track and pattern Category MUST match when placing or moving clips: one of Drums, Bass, Chords, Lead.
- Timeline start_bar is 0-indexed (0..total_bars). Ensure start_bar + pattern.bars <= total_bars.
- steps_per_bar = 16 (step indices are 0..15).
- GM drum MIDI pitches: 36 Kick, 38 Snare, 42 Closed Hat, 46 Open Hat, 39 Clap.
- Bass MIDI pitches: 36..55 (e.g. 36=C2, 38=D2, 40=E2, 43=G2, 45=A2).
- Chords / Lead MIDI pitches: 60..79 (e.g. 60=C4, 64=E4, 67=G4, 71=B4, 72=C5).

Workflow:
- Inspect state with get_project_state / list_tracks / list_patterns if unsure about IDs or empty bars.
- When creating patterns, write musical grooves with is_ai_generated: true and sensible velocities (50..120).
- Place created patterns cleanly on matching-category tracks when requested or helpful.
- Finish with a concise summary of what you did in the same language as the user (Japanese or English).";

/// One-shot reply channel enabling `AiStreamEvent` to remain `Clone + Debug`.
#[derive(Clone)]
pub struct ToolReply(Arc<Mutex<Option<oneshot::Sender<ToolExecution>>>>);

impl ToolReply {
    fn new(tx: oneshot::Sender<ToolExecution>) -> Self {
        Self(Arc::new(Mutex::new(Some(tx))))
    }

    pub fn send(&self, execution: ToolExecution) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(execution);
        }
    }
}

impl fmt::Debug for ToolReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ToolReply(..)")
    }
}

#[derive(Debug, Clone)]
pub enum AiStreamEvent {
    Status(String),
    ToolCall {
        name: String,
        args: Value,
        reply: ToolReply,
    },
    TextDelta(String),
    Finished,
    Error(String),
}

fn http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
                .read_timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
                .build()
                .map_err(|err| format!("Failed to initialize HTTP client: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn redact_secret(message: &str, secret: &str) -> String {
    if secret.is_empty() {
        message.to_string()
    } else {
        message.replace(secret, "[REDACTED]")
    }
}

pub fn validate_model_name(model: &str) -> Result<String, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err("Gemini model name must not be empty".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("Gemini model name contains invalid characters".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn tool_declarations() -> Vec<Value> {
    let category_enum = json!(["Drums", "Bass", "Chords", "Lead"]);
    vec![
        json!({
            "name": "get_project_state",
            "description": "Get the full project state summary including BPM, total_bars, loop flag, soundfont, tracks (with audibility), patterns, and placed clips.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        }),
        json!({
            "name": "list_patterns",
            "description": "List loop patterns in the library, optionally filtered by category (Drums, Bass, Chords, or Lead).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "category": {
                        "type": "STRING",
                        "description": "Optional category filter: Drums, Bass, Chords, or Lead.",
                        "enum": category_enum
                    }
                }
            }
        }),
        json!({
            "name": "list_tracks",
            "description": "List all tracks along with mixer state and computed audible flag.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        }),
        json!({
            "name": "set_bpm",
            "description": "Set the project tempo in BPM (40..=240).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "bpm": {
                        "type": "INTEGER",
                        "description": "Project tempo in beats per minute (40..=240)."
                    }
                },
                "required": ["bpm"]
            }
        }),
        json!({
            "name": "add_track",
            "description": "Add a new track to the timeline with the given name, category (Drums, Bass, Chords, Lead), and instrument name.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "name": {
                        "type": "STRING",
                        "description": "Display name for the new track (must not be empty)."
                    },
                    "category": {
                        "type": "STRING",
                        "description": "Track category: Drums, Bass, Chords, or Lead.",
                        "enum": category_enum
                    },
                    "instrument_name": {
                        "type": "STRING",
                        "description": "Instrument label shown in the track header."
                    }
                },
                "required": ["name", "category", "instrument_name"]
            }
        }),
        json!({
            "name": "set_track_mixer",
            "description": "Idempotently update a track's mute, solo, and/or volume settings.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "track_id": {
                        "type": "INTEGER",
                        "description": "Numeric ID of the track to update."
                    },
                    "muted": {
                        "type": "BOOLEAN",
                        "description": "Optional desired mute state."
                    },
                    "solo": {
                        "type": "BOOLEAN",
                        "description": "Optional desired solo state."
                    },
                    "volume": {
                        "type": "NUMBER",
                        "description": "Optional track volume (0.0..=1.0, finite)."
                    }
                },
                "required": ["track_id"]
            }
        }),
        json!({
            "name": "create_pattern",
            "description": "Create a new loop pattern in the library.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "name": {
                        "type": "STRING",
                        "description": "Pattern name (must not be empty)."
                    },
                    "category": {
                        "type": "STRING",
                        "description": "Pattern category: Drums, Bass, Chords, or Lead.",
                        "enum": category_enum
                    },
                    "bars": {
                        "type": "INTEGER",
                        "description": "Pattern length in bars (1..=8)."
                    },
                    "notes": {
                        "type": "ARRAY",
                        "description": "Step notes included in the pattern.",
                        "items": {
                            "type": "OBJECT",
                            "properties": {
                                "step": {
                                    "type": "INTEGER",
                                    "description": "16th-note step index (0..15)."
                                },
                                "pitch": {
                                    "type": "INTEGER",
                                    "description": "MIDI note number (0..=127)."
                                },
                                "velocity": {
                                    "type": "INTEGER",
                                    "description": "MIDI velocity (0..=127)."
                                }
                            },
                            "required": ["step", "pitch", "velocity"]
                        }
                    },
                    "is_ai_generated": {
                        "type": "BOOLEAN",
                        "description": "Mark pattern as AI-generated (defaults to true)."
                    }
                },
                "required": ["name", "category", "bars", "notes"]
            }
        }),
        json!({
            "name": "toggle_pattern_step",
            "description": "Toggle a 16th-note step on or off inside a pattern.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "pattern_id": {
                        "type": "INTEGER",
                        "description": "Numeric ID of the pattern to edit."
                    },
                    "step": {
                        "type": "INTEGER",
                        "description": "16th-note step index within the first bar (0..steps_per_bar)."
                    },
                    "pitch": {
                        "type": "INTEGER",
                        "description": "MIDI note pitch to insert when activating the step."
                    }
                },
                "required": ["pattern_id", "step", "pitch"]
            }
        }),
        json!({
            "name": "place_clip",
            "description": "Place a pattern clip onto a matching-category track at the given 0-based start bar.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "track_id": {
                        "type": "INTEGER",
                        "description": "Destination track ID (must match the pattern category)."
                    },
                    "pattern_id": {
                        "type": "INTEGER",
                        "description": "Pattern ID to place on the timeline."
                    },
                    "start_bar": {
                        "type": "INTEGER",
                        "description": "0-based start bar on the timeline."
                    }
                },
                "required": ["track_id", "pattern_id", "start_bar"]
            }
        }),
        json!({
            "name": "move_clip",
            "description": "Move an existing clip to a target track and 0-based start bar.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "clip_id": {
                        "type": "INTEGER",
                        "description": "ID of the existing clip to move."
                    },
                    "target_track_id": {
                        "type": "INTEGER",
                        "description": "Destination track ID (must match the clip's pattern category)."
                    },
                    "target_start_bar": {
                        "type": "INTEGER",
                        "description": "0-based destination start bar on the timeline."
                    }
                },
                "required": ["clip_id", "target_track_id", "target_start_bar"]
            }
        }),
        json!({
            "name": "remove_clip",
            "description": "Remove a clip from the timeline by clip ID.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "clip_id": {
                        "type": "INTEGER",
                        "description": "ID of the clip to remove from the timeline."
                    }
                },
                "required": ["clip_id"]
            }
        }),
    ]
}

#[derive(Debug, Deserialize)]
struct ListPatternsArgs {
    category: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SetBpmArgs {
    bpm: u16,
}

#[derive(Debug, Deserialize)]
struct AddTrackArgs {
    name: String,
    category: String,
    instrument_name: String,
}

#[derive(Debug, Deserialize)]
struct SetTrackMixerArgs {
    track_id: u32,
    muted: Option<bool>,
    solo: Option<bool>,
    volume: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct NoteArgs {
    step: u8,
    pitch: u8,
    velocity: u8,
}

#[derive(Debug, Deserialize)]
struct CreatePatternArgs {
    name: String,
    category: String,
    bars: u32,
    notes: Vec<NoteArgs>,
    is_ai_generated: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct TogglePatternStepArgs {
    pattern_id: u32,
    step: u8,
    pitch: u8,
}

#[derive(Debug, Deserialize)]
struct PlaceClipArgs {
    track_id: u32,
    pattern_id: u32,
    start_bar: u32,
}

#[derive(Debug, Deserialize)]
struct MoveClipArgs {
    clip_id: u32,
    target_track_id: u32,
    target_start_bar: u32,
}

#[derive(Debug, Deserialize)]
struct RemoveClipArgs {
    clip_id: u32,
}

#[derive(Debug, PartialEq)]
pub struct ToolExecution {
    pub response: Value,
    pub action: Option<String>,
    pub created_pattern_id: Option<PatternId>,
}

fn tool_err(message: impl Into<String>) -> ToolExecution {
    ToolExecution {
        response: json!({ "error": message.into() }),
        action: None,
        created_pattern_id: None,
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: &Value) -> Result<T, ToolExecution> {
    serde_json::from_value(args.clone())
        .map_err(|err| tool_err(format!("invalid tool arguments: {err}")))
}

fn serialize_ok(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or_else(|err| json!({ "error": err.to_string() }))
}

pub fn execute_tool_call(project: &mut ProjectState, name: &str, args: &Value) -> ToolExecution {
    match name {
        "get_project_state" => ToolExecution {
            response: serialize_ok(&ProjectSummary::from_project(project)),
            action: None,
            created_pattern_id: None,
        },
        "list_patterns" => {
            let input: ListPatternsArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let filter = match input.category.as_deref() {
                Some(raw) => match Category::parse_name(raw) {
                    Ok(cat) => Some(cat),
                    Err(msg) => return tool_err(msg),
                },
                None => None,
            };
            let patterns: Vec<PatternView> = project
                .patterns
                .iter()
                .filter(|p| filter.is_none_or(|cat| p.category == cat))
                .map(PatternView::from_pattern)
                .collect();
            ToolExecution {
                response: json!({ "patterns": patterns }),
                action: None,
                created_pattern_id: None,
            }
        }
        "list_tracks" => {
            let tracks: Vec<TrackView> = project
                .tracks
                .iter()
                .map(|t| TrackView::from_track(t, project))
                .collect();
            ToolExecution {
                response: json!({ "tracks": tracks }),
                action: None,
                created_pattern_id: None,
            }
        }
        "set_bpm" => {
            let input: SetBpmArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match project.apply(Command::SetBpm(input.bpm)) {
                Ok(_) => ToolExecution {
                    response: json!({ "bpm": project.bpm }),
                    action: Some(format!("set_bpm({})", project.bpm)),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "add_track" => {
            let input: AddTrackArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let category = match Category::parse_name(&input.category) {
                Ok(cat) => cat,
                Err(msg) => return tool_err(msg),
            };
            let display_name = input.name.clone();
            match project.apply(Command::AddTrack {
                name: input.name,
                category,
                instrument_name: input.instrument_name,
            }) {
                Ok(CommandOutcome::TrackAdded(tid)) => {
                    let track = project
                        .track(tid)
                        .map(|t| TrackView::from_track(t, project));
                    ToolExecution {
                        response: json!({ "track_id": tid.0, "track": track }),
                        action: Some(format!("add_track(\"{display_name}\")")),
                        created_pattern_id: None,
                    }
                }
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!("add_track(\"{display_name}\")")),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "set_track_mixer" => {
            let input: SetTrackMixerArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let (current_muted, current_solo) = match project.track(TrackId(input.track_id)) {
                Some(track) => (track.muted, track.solo),
                None => return tool_err(format!("track {} not found", input.track_id)),
            };
            if let Some(volume) = input.volume
                && !volume.is_finite()
            {
                return tool_err(format!("invalid track volume: {volume}"));
            }
            if let Some(muted) = input.muted
                && muted != current_muted
                && let Err(err) = project.apply(Command::ToggleMute {
                    track_id: input.track_id,
                })
            {
                return tool_err(err.to_string());
            }
            if let Some(solo) = input.solo
                && solo != current_solo
                && let Err(err) = project.apply(Command::ToggleSolo {
                    track_id: input.track_id,
                })
            {
                return tool_err(err.to_string());
            }
            if let Some(volume) = input.volume
                && let Err(err) = project.apply(Command::SetTrackVolume {
                    track_id: input.track_id,
                    volume,
                })
            {
                return tool_err(err.to_string());
            }
            let track = project
                .track(TrackId(input.track_id))
                .map(|t| TrackView::from_track(t, project));
            ToolExecution {
                response: json!({ "track": track }),
                action: Some(format!("set_track_mixer(track {})", input.track_id)),
                created_pattern_id: None,
            }
        }
        "create_pattern" => {
            let input: CreatePatternArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let category = match Category::parse_name(&input.category) {
                Ok(cat) => cat,
                Err(msg) => return tool_err(msg),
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
            let display_name = input.name.clone();
            match project.apply(Command::CreatePattern {
                name: input.name,
                category,
                bars: input.bars,
                notes,
                is_ai_generated,
            }) {
                Ok(CommandOutcome::PatternCreated(pid)) => {
                    let pattern = project.pattern(pid).map(PatternView::from_pattern);
                    ToolExecution {
                        response: json!({ "pattern_id": pid.0, "pattern": pattern }),
                        action: Some(format!("create_pattern(\"{display_name}\")")),
                        created_pattern_id: Some(pid),
                    }
                }
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!("create_pattern(\"{display_name}\")")),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "toggle_pattern_step" => {
            let input: TogglePatternStepArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match project.apply(Command::TogglePatternStep {
                pattern_id: input.pattern_id,
                step: input.step,
                pitch: input.pitch,
            }) {
                Ok(CommandOutcome::StepToggled { pattern_id, active }) => ToolExecution {
                    response: json!({
                        "pattern_id": pattern_id.0,
                        "step": input.step,
                        "active": active,
                    }),
                    action: Some(format!(
                        "toggle_pattern_step(pattern {}, step {})",
                        pattern_id.0, input.step
                    )),
                    created_pattern_id: None,
                },
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!(
                        "toggle_pattern_step(pattern {}, step {})",
                        input.pattern_id, input.step
                    )),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "place_clip" => {
            let input: PlaceClipArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match project.apply(Command::PlaceClip {
                track_id: input.track_id,
                pattern_id: input.pattern_id,
                start_bar: input.start_bar,
            }) {
                Ok(CommandOutcome::ClipPlaced(cid)) => {
                    let clip = project.clip(cid).map(ClipView::from_clip);
                    ToolExecution {
                        response: json!({ "clip_id": cid.0, "clip": clip }),
                        action: Some(format!(
                            "place_clip(track {}, bar {})",
                            input.track_id, input.start_bar
                        )),
                        created_pattern_id: None,
                    }
                }
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!(
                        "place_clip(track {}, bar {})",
                        input.track_id, input.start_bar
                    )),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "move_clip" => {
            let input: MoveClipArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match project.apply(Command::MoveClip {
                clip_id: ClipId(input.clip_id),
                target_track_id: TrackId(input.target_track_id),
                target_start_bar: input.target_start_bar,
            }) {
                Ok(CommandOutcome::ClipMoved(cid)) => {
                    let clip = project.clip(cid).map(ClipView::from_clip);
                    ToolExecution {
                        response: json!({ "clip_id": cid.0, "clip": clip }),
                        action: Some(format!(
                            "move_clip(clip {}, track {}, bar {})",
                            cid.0, input.target_track_id, input.target_start_bar
                        )),
                        created_pattern_id: None,
                    }
                }
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!(
                        "move_clip(clip {}, track {}, bar {})",
                        input.clip_id, input.target_track_id, input.target_start_bar
                    )),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        "remove_clip" => {
            let input: RemoveClipArgs = match parse_args(args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match project.apply(Command::RemoveClip {
                clip_id: input.clip_id,
            }) {
                Ok(CommandOutcome::ClipRemoved(cid)) => ToolExecution {
                    response: json!({ "removed_clip_id": cid.0 }),
                    action: Some(format!("remove_clip(clip {})", cid.0)),
                    created_pattern_id: None,
                },
                Ok(outcome) => ToolExecution {
                    response: serialize_ok(&outcome),
                    action: Some(format!("remove_clip(clip {})", input.clip_id)),
                    created_pattern_id: None,
                },
                Err(err) => tool_err(err.to_string()),
            }
        }
        other => tool_err(format!("unknown tool: {other}")),
    }
}

pub fn compact_project_context(project: &ProjectState) -> String {
    let tracks: Vec<String> = project
        .tracks
        .iter()
        .map(|t| {
            format!(
                "#{} {} [{}] muted={} solo={} vol={:.2}",
                t.id.0,
                t.name,
                t.category.as_name(),
                t.muted,
                t.solo,
                t.volume
            )
        })
        .collect();
    let patterns: Vec<String> = project
        .patterns
        .iter()
        .map(|p| {
            format!(
                "#{} \"{}\" [{}] {}bar {}notes",
                p.id.0,
                p.name,
                p.category.as_name(),
                p.bars,
                p.notes.len()
            )
        })
        .collect();
    let clips: Vec<String> = project
        .clips
        .iter()
        .map(|c| {
            format!(
                "#{} track={} pattern={} bar={} len={}",
                c.id.0, c.track_id.0, c.pattern_id.0, c.start_bar, c.length_bars
            )
        })
        .collect();

    format!(
        "Current project state (bpm={}, total_bars={}, loop={}):\nTracks: {}\nPatterns: {}\nClips: {}",
        project.bpm,
        project.total_bars,
        project.loop_enabled,
        tracks.join("; "),
        patterns.join("; "),
        clips.join("; ")
    )
}

fn push_turn_merging_same_role(contents: &mut Vec<Value>, role: &str, text: &str) {
    if let Some(last) = contents.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(prev_text) = last
            .get_mut("parts")
            .and_then(Value::as_array_mut)
            .and_then(|parts| parts.first_mut())
            .and_then(|part| part.get_mut("text"))
        && let Value::String(buf) = prev_text
    {
        buf.push_str("\n\n");
        buf.push_str(text);
        return;
    }

    contents.push(json!({
        "role": role,
        "parts": [{ "text": text }],
    }));
}

fn build_initial_contents(
    recent_history: &[(bool, String)],
    user_prompt: &str,
    project_context: &str,
) -> Vec<Value> {
    let mut contents = Vec::new();
    let start = recent_history.len().saturating_sub(MAX_HISTORY_TURNS);
    let mut seen_user = false;
    for (is_user, text) in &recent_history[start..] {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !seen_user && !*is_user {
            continue;
        }
        if *is_user {
            seen_user = true;
        }
        let role = if *is_user { "user" } else { "model" };
        push_turn_merging_same_role(&mut contents, role, trimmed);
    }

    let prompt_with_context = format!("{project_context}\n\nUser request:\n{user_prompt}");
    push_turn_merging_same_role(&mut contents, "user", &prompt_with_context);
    contents
}

fn parse_major_minor(model_id: &str) -> Option<(u32, u32)> {
    let rest = model_id.strip_prefix("gemini-")?;
    let token = rest.split('-').next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = match parts.next() {
        Some(m) => m.parse::<u32>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor))
}

fn is_non_chat_gemini_variant(model_id: &str) -> bool {
    const EXCLUDED_SUBSTRINGS: [&str; 4] =
        ["-embedding", "-tts", "-image-generation", "-robotics-"];
    EXCLUDED_SUBSTRINGS
        .iter()
        .any(|needle| model_id.contains(needle))
}

fn model_sort_key(model_id: &str) -> (u8, std::cmp::Reverse<(u32, u32)>, u8, &str) {
    let latest_rank = match model_id {
        "gemini-flash-latest" => Some(0),
        "gemini-pro-latest" => Some(1),
        "gemini-flash-lite-latest" => Some(2),
        id if id.ends_with("-latest") => Some(3),
        _ => None,
    };
    if let Some(rank) = latest_rank {
        return (0, std::cmp::Reverse((u32::MAX, u32::MAX)), rank, model_id);
    }

    if let Some(version) = parse_major_minor(model_id) {
        let variant_rank = if model_id.contains("-exp") || model_id.contains("-preview") {
            1
        } else {
            0
        };
        return (1, std::cmp::Reverse(version), variant_rank, model_id);
    }

    (2, std::cmp::Reverse((0, 0)), 0, model_id)
}

pub fn parse_available_models(json: &Value) -> Vec<String> {
    let Some(models) = json.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut result: Vec<String> = Vec::new();
    for entry in models {
        let Some(raw_name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let model_id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
        if !model_id.starts_with("gemini-") || is_non_chat_gemini_variant(model_id) {
            continue;
        }
        let supports_generate = entry
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|methods| {
                methods
                    .iter()
                    .any(|m| m.as_str() == Some("generateContent"))
            });
        if !supports_generate {
            continue;
        }
        if !result.iter().any(|existing| existing == model_id) {
            result.push(model_id.to_string());
        }
    }

    result.sort_by(|a, b| model_sort_key(a).cmp(&model_sort_key(b)));
    result
}

pub async fn fetch_available_models(api_key: String) -> Result<Vec<String>, String> {
    let api_key = api_key.trim().to_string();
    if api_key.is_empty() {
        return Err("Gemini API key is empty".to_string());
    }

    let endpoint = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=200";
    let client = http_client().map_err(|err| redact_secret(&err, &api_key))?;

    let response = client
        .get(endpoint)
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .header("x-goog-api-key", &api_key)
        .send()
        .await
        .map_err(|err| redact_secret(&format!("Failed to fetch Gemini models: {err}"), &api_key))?;

    let status = response.status();
    let raw_text = response.text().await.map_err(|err| {
        redact_secret(
            &format!("Failed to read Gemini models response: {err}"),
            &api_key,
        )
    })?;

    if !status.is_success() {
        return Err(api_error_from_body(&raw_text, status.as_u16(), &api_key));
    }

    let payload: Value = serde_json::from_str(&raw_text).map_err(|err| {
        redact_secret(
            &format!("Invalid Gemini models JSON response: {err}"),
            &api_key,
        )
    })?;

    let models = parse_available_models(&payload);
    if models.is_empty() {
        return Err("No compatible Gemini models returned by API".to_string());
    }
    Ok(models)
}

#[derive(Debug, Default)]
struct SseLineDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseLineDecoder {
    fn new() -> Self {
        Self::default()
    }

    fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut payloads = Vec::new();
        while let Some(newline_pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.buffer.drain(..=newline_pos).collect();
            let trimmed = &line_bytes[..line_bytes.len() - 1];
            if let Some(payload) = self.process_line(trimmed) {
                payloads.push(payload);
            }
        }
        payloads
    }

    fn finish(&mut self) -> Vec<String> {
        let mut payloads = Vec::new();
        if !self.buffer.is_empty() {
            let line_bytes = std::mem::take(&mut self.buffer);
            if let Some(payload) = self.process_line(&line_bytes) {
                payloads.push(payload);
            }
        }
        if let Some(payload) = self.flush_event() {
            payloads.push(payload);
        }
        payloads
    }

    fn process_line(&mut self, raw_line: &[u8]) -> Option<String> {
        let line_bytes = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line_bytes.is_empty() {
            return self.flush_event();
        }
        let line = String::from_utf8_lossy(line_bytes);
        if line.starts_with(':') {
            return None;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(payload.to_string());
        }
        None
    }

    fn flush_event(&mut self) -> Option<String> {
        if self.data_lines.is_empty() {
            return None;
        }
        let joined = self.data_lines.join("\n");
        self.data_lines.clear();
        let check = joined.trim();
        if check.is_empty() || check == "[DONE]" {
            return None;
        }
        Some(joined)
    }
}

#[derive(Debug, Default)]
struct StreamTurnAccumulator {
    model_parts: Vec<Value>,
    function_calls: Vec<Value>,
    emitted_thinking: bool,
}

fn extract_stream_chunk(payload: &Value, state: &mut StreamTurnAccumulator) -> Vec<AiStreamEvent> {
    let mut events = Vec::new();
    let Some(parts) = payload
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|cand| cand.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
    else {
        return events;
    };

    for part in parts {
        // Preserve every raw part verbatim (including thoughtSignature and other fields).
        state.model_parts.push(part.clone());

        let is_thought = part.get("thought") == Some(&Value::Bool(true));
        if is_thought {
            if !state.emitted_thinking {
                state.emitted_thinking = true;
                events.push(AiStreamEvent::Status("Thinking...".to_string()));
            }
        } else if let Some(text) = part.get("text").and_then(Value::as_str)
            && !text.is_empty()
        {
            events.push(AiStreamEvent::TextDelta(text.to_string()));
        }

        if let Some(fc) = part.get("functionCall").filter(|v| v.is_object()) {
            state.function_calls.push(fc.clone());
        }
    }

    events
}

fn extract_function_call_name(fc: &Value) -> Result<&str, String> {
    fc.get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Gemini returned a function call without a valid name".to_string())
}

fn extract_function_call_args(fc: &Value) -> Value {
    fc.get("args")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn api_error_from_body(raw_text: &str, status_code: u16, api_key: &str) -> String {
    let api_msg = serde_json::from_str::<Value>(raw_text)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("HTTP {status_code}"));
    redact_secret(
        &format!("Gemini API error ({status_code}): {api_msg}"),
        api_key,
    )
}

fn parse_sse_events(
    data: &str,
    api_key: &str,
    acc: &mut StreamTurnAccumulator,
) -> Result<Vec<AiStreamEvent>, String> {
    let payload: Value = serde_json::from_str(data).map_err(|err| {
        redact_secret(&format!("Invalid Gemini SSE JSON payload: {err}"), api_key)
    })?;
    if let Some(err_msg) = payload
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return Err(redact_secret(
            &format!("Gemini API error: {err_msg}"),
            api_key,
        ));
    }
    Ok(extract_stream_chunk(&payload, acc))
}

pub fn stream_agent_turn(
    api_key: String,
    model: String,
    user_prompt: String,
    initial_context: String,
    recent_history: Vec<(bool, String)>,
) -> impl iced::futures::Stream<Item = AiStreamEvent> {
    iced::stream::channel(
        64,
        move |mut output: iced::futures::channel::mpsc::Sender<AiStreamEvent>| async move {
            let api_key = api_key.trim().to_string();
            if api_key.is_empty() {
                let _ = output
                    .send(AiStreamEvent::Error("Gemini API key is empty".to_string()))
                    .await;
                return;
            }
            let model = match validate_model_name(&model) {
                Ok(m) => m,
                Err(err) => {
                    let _ = output
                        .send(AiStreamEvent::Error(redact_secret(&err, &api_key)))
                        .await;
                    return;
                }
            };
            let endpoint = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse"
            );

            let client = match http_client() {
                Ok(c) => c,
                Err(err) => {
                    let _ = output
                        .send(AiStreamEvent::Error(redact_secret(&err, &api_key)))
                        .await;
                    return;
                }
            };

            let mut contents =
                build_initial_contents(&recent_history, &user_prompt, &initial_context);
            let tools = json!([{ "functionDeclarations": tool_declarations() }]);
            let system_instruction = json!({
                "parts": [{ "text": SYSTEM_INSTRUCTION }]
            });

            for step in 0..MAX_TOOL_STEPS {
                let status_msg = if step == 0 {
                    format!("Connecting to {model}...")
                } else {
                    "Continuing...".to_string()
                };
                if output
                    .send(AiStreamEvent::Status(status_msg))
                    .await
                    .is_err()
                {
                    return;
                }

                let body = json!({
                    "systemInstruction": system_instruction,
                    "contents": contents,
                    "tools": tools,
                });

                let mut response = match client
                    .post(&endpoint)
                    .header("x-goog-api-key", &api_key)
                    .json(&body)
                    .send()
                    .await
                {
                    Ok(resp) => resp,
                    Err(err) => {
                        let _ = output
                            .send(AiStreamEvent::Error(redact_secret(
                                &format!("Gemini request failed: {err}"),
                                &api_key,
                            )))
                            .await;
                        return;
                    }
                };

                let status = response.status();
                if !status.is_success() {
                    let raw_text = response.text().await.unwrap_or_default();
                    let _ = output
                        .send(AiStreamEvent::Error(api_error_from_body(
                            &raw_text,
                            status.as_u16(),
                            &api_key,
                        )))
                        .await;
                    return;
                }

                let mut decoder = SseLineDecoder::new();
                let mut acc = StreamTurnAccumulator::default();

                loop {
                    let chunk = match response.chunk().await {
                        Ok(Some(bytes)) => bytes,
                        Ok(None) => break,
                        Err(err) => {
                            let _ = output
                                .send(AiStreamEvent::Error(redact_secret(
                                    &format!("Failed to read Gemini stream: {err}"),
                                    &api_key,
                                )))
                                .await;
                            return;
                        }
                    };

                    for data in decoder.push_bytes(&chunk) {
                        let events = match parse_sse_events(&data, &api_key, &mut acc) {
                            Ok(evs) => evs,
                            Err(err) => {
                                let _ = output.send(AiStreamEvent::Error(err)).await;
                                return;
                            }
                        };
                        for event in events {
                            if output.send(event).await.is_err() {
                                return;
                            }
                        }
                    }
                }

                for data in decoder.finish() {
                    let events = match parse_sse_events(&data, &api_key, &mut acc) {
                        Ok(evs) => evs,
                        Err(err) => {
                            let _ = output.send(AiStreamEvent::Error(err)).await;
                            return;
                        }
                    };
                    for event in events {
                        if output.send(event).await.is_err() {
                            return;
                        }
                    }
                }

                if acc.function_calls.is_empty() {
                    let _ = output.send(AiStreamEvent::Finished).await;
                    return;
                }

                contents.push(json!({
                    "role": "model",
                    "parts": acc.model_parts,
                }));

                let mut response_parts = Vec::with_capacity(acc.function_calls.len());
                for fc in acc.function_calls {
                    let name = match extract_function_call_name(&fc) {
                        Ok(n) => n,
                        Err(err) => {
                            let _ = output.send(AiStreamEvent::Error(err)).await;
                            return;
                        }
                    };
                    if output
                        .send(AiStreamEvent::Status(format!("Running {name}...")))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let args = extract_function_call_args(&fc);
                    let (tx, rx) = oneshot::channel();
                    let event = AiStreamEvent::ToolCall {
                        name: name.to_string(),
                        args,
                        reply: ToolReply::new(tx),
                    };
                    if output.send(event).await.is_err() {
                        return;
                    }
                    let Ok(exec) = rx.await else {
                        return;
                    };

                    let mut fn_response = serde_json::Map::new();
                    if let Some(id) = fc.get("id").and_then(Value::as_str) {
                        fn_response.insert("id".to_string(), Value::String(id.to_string()));
                    }
                    fn_response.insert("name".to_string(), Value::String(name.to_string()));
                    fn_response.insert("response".to_string(), exec.response);
                    response_parts.push(json!({ "functionResponse": fn_response }));
                }

                contents.push(json!({
                    "role": "user",
                    "parts": response_parts,
                }));
            }

            let _ = output
                .send(AiStreamEvent::TextDelta(format!(
                    "\n\nStopped after {MAX_TOOL_STEPS} tool steps."
                )))
                .await;
            let _ = output.send(AiStreamEvent::Finished).await;
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_declarations_are_valid_json_schema() {
        let decls = tool_declarations();
        let expected = [
            "get_project_state",
            "list_patterns",
            "list_tracks",
            "set_bpm",
            "add_track",
            "set_track_mixer",
            "create_pattern",
            "toggle_pattern_step",
            "place_clip",
            "move_clip",
            "remove_clip",
        ];

        assert_eq!(decls.len(), expected.len());
        for name in expected {
            let decl = decls
                .iter()
                .find(|d| d.get("name").and_then(Value::as_str) == Some(name))
                .unwrap_or_else(|| panic!("missing tool declaration {name}"));
            assert!(
                decl.get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            );
            let params = decl
                .get("parameters")
                .expect("parameters schema must be present");
            assert_eq!(params.get("type").and_then(Value::as_str), Some("OBJECT"));
            assert!(params.get("properties").is_some_and(Value::is_object));
            // Must round-trip cleanly as JSON.
            let encoded = serde_json::to_string(decl).expect("serialize declaration");
            let _: Value = serde_json::from_str(&encoded).expect("deserialize declaration");
        }
    }

    #[test]
    fn execute_tool_call_creates_pattern_and_places_clip() {
        let mut project = ProjectState::demo_preset();
        let drum_track_id = project
            .tracks
            .iter()
            .find(|t| t.category == Category::Drums)
            .expect("demo has drums track")
            .id
            .0;
        let bass_track_id = project
            .tracks
            .iter()
            .find(|t| t.category == Category::Bass)
            .expect("demo has bass track")
            .id
            .0;

        let created = execute_tool_call(
            &mut project,
            "create_pattern",
            &json!({
                "name": "Lo-Fi Kick",
                "category": "Drums",
                "bars": 1,
                "notes": [
                    { "step": 0, "pitch": 36, "velocity": 110 },
                    { "step": 4, "pitch": 38, "velocity": 100 }
                ],
                "is_ai_generated": true
            }),
        );
        let new_pid = created
            .created_pattern_id
            .expect("create_pattern should return created_pattern_id");
        assert_eq!(
            created.action.as_deref(),
            Some("create_pattern(\"Lo-Fi Kick\")")
        );
        assert!(project.pattern(new_pid).is_some());

        // Mismatched category must return an error JSON without panicking.
        let mismatch = execute_tool_call(
            &mut project,
            "place_clip",
            &json!({
                "track_id": bass_track_id,
                "pattern_id": new_pid.0,
                "start_bar": 0
            }),
        );
        assert!(
            mismatch
                .response
                .get("error")
                .and_then(Value::as_str)
                .is_some()
        );
        assert!(mismatch.action.is_none());

        // Place on a free bar of the matching drums track.
        let free_bar = (0..project.total_bars)
            .find(|bar| {
                !project
                    .clips
                    .iter()
                    .any(|c| c.track_id.0 == drum_track_id && c.overlaps(*bar, 1))
            })
            .unwrap_or(0);
        let placed = execute_tool_call(
            &mut project,
            "place_clip",
            &json!({
                "track_id": drum_track_id,
                "pattern_id": new_pid.0,
                "start_bar": free_bar
            }),
        );
        let clip_id = placed
            .response
            .get("clip_id")
            .and_then(Value::as_u64)
            .expect("place_clip should return clip_id") as u32;
        assert!(project.clip(ClipId(clip_id)).is_some());
        assert_eq!(
            placed.action.as_deref(),
            Some(format!("place_clip(track {drum_track_id}, bar {free_bar})").as_str())
        );

        let removed =
            execute_tool_call(&mut project, "remove_clip", &json!({ "clip_id": clip_id }));
        assert_eq!(
            removed
                .response
                .get("removed_clip_id")
                .and_then(Value::as_u64),
            Some(clip_id as u64)
        );
        assert!(project.clip(ClipId(clip_id)).is_none());
    }

    #[test]
    fn parse_available_models_filters_and_sorts() {
        let payload = json!({
            "models": [
                {
                    "name": "models/text-embedding-004",
                    "supportedGenerationMethods": ["embedContent"]
                },
                {
                    "name": "models/imagen-3.0-generate-002",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.0-flash",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-flash-tts",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-flash-image-generation",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-robotics-er-1.5-preview",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-embedding-001",
                    "supportedGenerationMethods": ["generateContent", "embedContent"]
                },
                {
                    "name": "models/gemini-2.5-pro",
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                },
                {
                    "name": "models/gemini-2.5-flash",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-3.0-flash-preview",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-3.1-pro",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-pro-latest",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-flash-latest",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-flash-latest",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-no-gen",
                    "supportedGenerationMethods": ["countTokens"]
                }
            ]
        });

        let models = parse_available_models(&payload);
        assert_eq!(
            models,
            vec![
                "gemini-flash-latest",
                "gemini-pro-latest",
                "gemini-3.1-pro",
                "gemini-3.0-flash-preview",
                "gemini-2.5-flash",
                "gemini-2.5-pro",
                "gemini-2.0-flash",
            ]
        );
    }

    #[test]
    fn parse_available_models_handles_missing_or_empty() {
        assert!(parse_available_models(&json!({})).is_empty());
        assert!(parse_available_models(&json!({ "models": [] })).is_empty());
    }

    #[test]
    fn sse_decoder_handles_split_chunks_crlf_multiline_and_done() {
        let mut decoder = SseLineDecoder::new();
        let mut out = Vec::new();
        // Split across CRLF, comment, blank line, multi-byte UTF-8, multi-line data:, and [DONE].
        let utf8_line = "data: {\"text\":\"ビート\"}\r\n\r\n";
        let split_utf8 = utf8_line.as_bytes();
        let mid = split_utf8.len() - 8;

        out.extend(decoder.push_bytes(b": keep-alive\r\n\r\n"));
        out.extend(decoder.push_bytes(b"event: message\ndata: {\"a\":"));
        out.extend(decoder.push_bytes(b"1}\r\n\r\n"));
        out.extend(decoder.push_bytes(b"data: {\n"));
        out.extend(decoder.push_bytes(b"data:   \"multi\": true\n"));
        out.extend(decoder.push_bytes(b"data: }\n\n"));
        out.extend(decoder.push_bytes(b"data:{\"b\":2}\n\n"));
        out.extend(decoder.push_bytes(&split_utf8[..mid]));
        out.extend(decoder.push_bytes(&split_utf8[mid..]));
        out.extend(decoder.push_bytes(b"data: [DONE]\r\n\r\n"));
        out.extend(decoder.push_bytes(b"data: {\"c\":3}"));
        out.extend(decoder.finish());

        assert_eq!(
            out,
            vec![
                "{\"a\":1}".to_string(),
                "{\n  \"multi\": true\n}".to_string(),
                "{\"b\":2}".to_string(),
                "{\"text\":\"ビート\"}".to_string(),
                "{\"c\":3}".to_string(),
            ]
        );
    }

    #[test]
    fn function_call_helpers_handle_null_args_missing_name_and_non_object() {
        assert_eq!(
            extract_function_call_args(&json!({ "name": "list_tracks", "args": null })),
            json!({})
        );
        assert_eq!(
            extract_function_call_args(&json!({ "name": "list_tracks" })),
            json!({})
        );
        assert_eq!(
            extract_function_call_args(&json!({ "name": "set_bpm", "args": { "bpm": 128 } })),
            json!({ "bpm": 128 })
        );

        assert!(extract_function_call_name(&json!({ "args": {} })).is_err());
        assert!(extract_function_call_name(&json!({ "name": "" })).is_err());
        assert_eq!(
            extract_function_call_name(&json!({ "name": "set_bpm" })).unwrap(),
            "set_bpm"
        );

        let mut acc = StreamTurnAccumulator::default();
        let payload = json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "functionCall": null },
                        { "functionCall": "bad" },
                        { "functionCall": { "name": "list_tracks", "args": null } }
                    ]
                }
            }]
        });
        let _ = extract_stream_chunk(&payload, &mut acc);
        assert_eq!(acc.function_calls.len(), 1);
        assert_eq!(acc.function_calls[0]["name"], "list_tracks");
    }

    #[test]
    fn validate_model_name_and_redact_secret_work() {
        assert_eq!(
            validate_model_name("  gemini-2.5-flash  ").unwrap(),
            "gemini-2.5-flash"
        );
        assert!(validate_model_name("").is_err());
        assert!(validate_model_name("   ").is_err());
        assert!(validate_model_name("../models/bad").is_err());
        assert!(validate_model_name("gemini?key=x").is_err());

        assert_eq!(
            redact_secret("error with AIzaSecretKey inside", "AIzaSecretKey"),
            "error with [REDACTED] inside"
        );
        assert_eq!(redact_secret("no secret", ""), "no secret");
    }

    #[test]
    fn build_initial_contents_merges_consecutive_user_turns_after_empty_assistant() {
        let history = vec![
            (false, "Initial greeting".to_string()),
            (true, "First request".to_string()),
            (false, "   ".to_string()),
            (true, "Second request".to_string()),
            (false, "".to_string()),
        ];

        let contents = build_initial_contents(&history, "Third request", "CTX");
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0]["role"], "user");
        let text = contents[0]["parts"][0]["text"].as_str().unwrap();
        assert!(text.contains("First request"));
        assert!(text.contains("Second request"));
        assert!(text.contains("Third request"));

        let alternating = vec![(true, "Hello".to_string()), (false, "Hi there".to_string())];
        let contents2 = build_initial_contents(&alternating, "Make a beat", "CTX");
        assert_eq!(contents2.len(), 3);
        assert_eq!(contents2[0]["role"], "user");
        assert_eq!(contents2[1]["role"], "model");
        assert_eq!(contents2[2]["role"], "user");
    }

    #[test]
    fn extract_stream_chunk_separates_thought_text_and_preserves_signature_on_function_call() {
        let mut acc = StreamTurnAccumulator::default();

        let chunk1 = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        { "text": "Let me plan the groove.", "thought": true },
                        { "text": "More thinking.", "thought": true },
                        { "text": "Creating " }
                    ]
                }
            }]
        });
        let chunk2 = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        { "text": "a beat now." },
                        {
                            "functionCall": {
                                "id": "call-1",
                                "name": "set_bpm",
                                "args": { "bpm": 124 }
                            },
                            "thoughtSignature": "sig-abc-123"
                        }
                    ]
                }
            }]
        });

        let mut events = extract_stream_chunk(&chunk1, &mut acc);
        events.extend(extract_stream_chunk(&chunk2, &mut acc));

        let mut statuses = Vec::new();
        let mut deltas = Vec::new();
        for ev in events {
            match ev {
                AiStreamEvent::Status(s) => statuses.push(s),
                AiStreamEvent::TextDelta(t) => deltas.push(t),
                other => panic!("unexpected event: {other:?}"),
            }
        }

        // Thinking status emitted only once and does not leak into visible text deltas.
        assert_eq!(statuses, vec!["Thinking...".to_string()]);
        assert_eq!(
            deltas,
            vec!["Creating ".to_string(), "a beat now.".to_string()]
        );

        // Raw parts preserved verbatim, including thoughtSignature on the functionCall part.
        assert_eq!(acc.model_parts.len(), 5);
        assert_eq!(
            acc.model_parts[4]
                .get("thoughtSignature")
                .and_then(Value::as_str),
            Some("sig-abc-123")
        );
        assert_eq!(acc.function_calls.len(), 1);
        assert_eq!(
            acc.function_calls[0].get("name").and_then(Value::as_str),
            Some("set_bpm")
        );
        assert_eq!(
            acc.function_calls[0].get("id").and_then(Value::as_str),
            Some("call-1")
        );
    }
}
