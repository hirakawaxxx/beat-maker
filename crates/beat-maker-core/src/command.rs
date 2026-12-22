use std::fmt;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::audio::BUILTIN_SYNTH_NAME;
use crate::model::{
    Category, ClipId, DEFAULT_STEPS_PER_BAR, LoopPattern, MAX_BPM, MIN_BPM, PatternId, PlacedClip,
    ProjectState, StepNote, Track, TrackId,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    TogglePlay,
    Stop,
    ToggleLoop,
    SetBpm(u16),
    SeekBeat(f32),
    AdvancePlayhead {
        delta_seconds: f32,
    },
    PlaceClip {
        track_id: u32,
        pattern_id: u32,
        start_bar: u32,
    },
    RemoveClip {
        clip_id: u32,
    },
    MoveClip {
        clip_id: ClipId,
        target_track_id: TrackId,
        target_start_bar: u32,
    },
    ToggleMute {
        track_id: u32,
    },
    ToggleSolo {
        track_id: u32,
    },
    SetTrackVolume {
        track_id: u32,
        volume: f32,
    },
    AddTrack {
        name: String,
        category: Category,
        instrument_name: String,
    },
    CreatePattern {
        name: String,
        category: Category,
        bars: u32,
        notes: Vec<StepNote>,
        is_ai_generated: bool,
    },
    TogglePatternStep {
        pattern_id: u32,
        step: u8,
        pitch: u8,
    },
    SelectSoundFont(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandOutcome {
    None,
    TrackAdded(TrackId),
    PatternCreated(PatternId),
    ClipPlaced(ClipId),
    ClipMoved(ClipId),
    ClipRemoved(ClipId),
    StepToggled { pattern_id: PatternId, active: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreError {
    InvalidBpm {
        bpm: u16,
        min: u16,
        max: u16,
    },
    InvalidBeat(f32),
    InvalidDeltaSeconds(f32),
    InvalidVolume(f32),
    TrackNotFound(u32),
    PatternNotFound(u32),
    ClipNotFound(u32),
    StartBarOutOfBounds {
        start_bar: u32,
        total_bars: u32,
    },
    BarOutOfRange {
        start_bar: u32,
        length_bars: u32,
        total_bars: u32,
    },
    InvalidPatternName,
    InvalidPatternBars(u32),
    InvalidNote {
        reason: String,
    },
    EmptyName,
    CategoryMismatch {
        track_category: Category,
        pattern_category: Category,
    },
    StepOutOfRange {
        step: u8,
        max_steps: u8,
    },
    EmptySoundFontName,
    InvalidSoundFontName(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::InvalidBpm { bpm, min, max } => {
                write!(f, "BPM {bpm} is out of range ({min}..={max})")
            }
            CoreError::InvalidBeat(beat) => write!(f, "invalid beat position: {beat}"),
            CoreError::InvalidDeltaSeconds(dt) => write!(f, "invalid time delta: {dt}"),
            CoreError::InvalidVolume(v) => write!(f, "invalid track volume: {v}"),
            CoreError::TrackNotFound(id) => write!(f, "track {id} not found"),
            CoreError::PatternNotFound(id) => write!(f, "pattern {id} not found"),
            CoreError::ClipNotFound(id) => write!(f, "clip {id} not found"),
            CoreError::StartBarOutOfBounds {
                start_bar,
                total_bars,
            } => write!(
                f,
                "start bar {start_bar} is out of bounds (timeline has {total_bars} bars)"
            ),
            CoreError::BarOutOfRange {
                start_bar,
                length_bars,
                total_bars,
            } => write!(
                f,
                "clip range {start_bar}..{} is out of bounds (timeline has {total_bars} bars)",
                start_bar.saturating_add(*length_bars)
            ),
            CoreError::InvalidPatternName => write!(f, "pattern name must not be empty"),
            CoreError::InvalidPatternBars(bars) => {
                write!(f, "pattern bars {bars} must be between 1 and 8")
            }
            CoreError::InvalidNote { reason } => write!(f, "invalid note: {reason}"),
            CoreError::EmptyName => write!(f, "name must not be empty"),
            CoreError::CategoryMismatch {
                track_category,
                pattern_category,
            } => write!(
                f,
                "cannot place {} pattern on {} track",
                pattern_category.label(),
                track_category.label()
            ),
            CoreError::StepOutOfRange { step, max_steps } => {
                write!(f, "step {step} is out of range (0..{max_steps})")
            }
            CoreError::EmptySoundFontName => write!(f, "soundfont name must not be empty"),
            CoreError::InvalidSoundFontName(name) => write!(
                f,
                "invalid soundfont name '{name}': must be a plain filename or '{BUILTIN_SYNTH_NAME}'"
            ),
        }
    }
}

impl std::error::Error for CoreError {}

/// Validates a soundfont selection name, rejecting empty names and path traversal.
pub fn validate_soundfont_name(name: &str) -> Result<&str, CoreError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::EmptySoundFontName);
    }
    if trimmed == BUILTIN_SYNTH_NAME {
        return Ok(trimmed);
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(CoreError::InvalidSoundFontName(trimmed.to_string()));
    }
    let mut components = Path::new(trimmed).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err(CoreError::InvalidSoundFontName(trimmed.to_string())),
    }
}

impl ProjectState {
    pub fn apply(&mut self, command: Command) -> Result<CommandOutcome, CoreError> {
        match command {
            Command::TogglePlay => {
                self.is_playing = !self.is_playing;
                Ok(CommandOutcome::None)
            }
            Command::Stop => {
                self.is_playing = false;
                self.playhead_beats = 0.0;
                Ok(CommandOutcome::None)
            }
            Command::ToggleLoop => {
                self.loop_enabled = !self.loop_enabled;
                Ok(CommandOutcome::None)
            }
            Command::SetBpm(bpm) => {
                if !(MIN_BPM..=MAX_BPM).contains(&bpm) {
                    return Err(CoreError::InvalidBpm {
                        bpm,
                        min: MIN_BPM,
                        max: MAX_BPM,
                    });
                }
                self.bpm = bpm;
                Ok(CommandOutcome::None)
            }
            Command::SeekBeat(beat) => {
                if !beat.is_finite() {
                    return Err(CoreError::InvalidBeat(beat));
                }
                let max_beat = self.total_beats();
                self.playhead_beats = beat.clamp(0.0, max_beat);
                Ok(CommandOutcome::None)
            }
            Command::AdvancePlayhead { delta_seconds } => {
                if !delta_seconds.is_finite() || delta_seconds < 0.0 {
                    return Err(CoreError::InvalidDeltaSeconds(delta_seconds));
                }
                if !self.is_playing {
                    return Ok(CommandOutcome::None);
                }

                let beats_per_second = f32::from(self.bpm) / 60.0;
                let total_beats = self.total_beats();
                let next_beat = self.playhead_beats + delta_seconds * beats_per_second;

                if total_beats <= 0.0 {
                    self.playhead_beats = 0.0;
                    self.is_playing = false;
                } else if self.loop_enabled {
                    self.playhead_beats = next_beat.rem_euclid(total_beats);
                } else if next_beat >= total_beats {
                    self.playhead_beats = total_beats;
                    self.is_playing = false;
                } else {
                    self.playhead_beats = next_beat;
                }
                Ok(CommandOutcome::None)
            }
            Command::PlaceClip {
                track_id,
                pattern_id,
                start_bar,
            } => {
                let tid = TrackId(track_id);
                let track_category = self
                    .track(tid)
                    .map(|t| t.category)
                    .ok_or(CoreError::TrackNotFound(track_id))?;
                let pid = PatternId(pattern_id);
                let (pattern_bars, pattern_category) = self
                    .pattern(pid)
                    .map(|p| (p.bars, p.category))
                    .ok_or(CoreError::PatternNotFound(pattern_id))?;

                if track_category != pattern_category {
                    return Err(CoreError::CategoryMismatch {
                        track_category,
                        pattern_category,
                    });
                }

                if start_bar >= self.total_bars {
                    return Err(CoreError::StartBarOutOfBounds {
                        start_bar,
                        total_bars: self.total_bars,
                    });
                }

                let length_bars = pattern_bars.min(self.total_bars.saturating_sub(start_bar));

                // Replace any overlapping clips on the same track so painting feels predictable.
                self.clips
                    .retain(|c| c.track_id != tid || !c.overlaps(start_bar, length_bars));

                let clip_id = ClipId(self.next_clip_id);
                self.next_clip_id = self.next_clip_id.saturating_add(1);

                self.clips.push(PlacedClip {
                    id: clip_id,
                    track_id: tid,
                    pattern_id: pid,
                    start_bar,
                    length_bars,
                });

                Ok(CommandOutcome::ClipPlaced(clip_id))
            }
            Command::RemoveClip { clip_id } => {
                let cid = ClipId(clip_id);
                let Some(pos) = self.clips.iter().position(|c| c.id == cid) else {
                    return Err(CoreError::ClipNotFound(clip_id));
                };
                self.clips.remove(pos);
                Ok(CommandOutcome::ClipRemoved(cid))
            }
            Command::MoveClip {
                clip_id,
                target_track_id,
                target_start_bar,
            } => {
                let (length_bars, pattern_id) = self
                    .clips
                    .iter()
                    .find(|c| c.id == clip_id)
                    .map(|c| (c.length_bars, c.pattern_id))
                    .ok_or(CoreError::ClipNotFound(clip_id.0))?;

                let track_category = self
                    .track(target_track_id)
                    .map(|t| t.category)
                    .ok_or(CoreError::TrackNotFound(target_track_id.0))?;

                let pattern_category = self
                    .pattern(pattern_id)
                    .map(|p| p.category)
                    .ok_or(CoreError::PatternNotFound(pattern_id.0))?;

                if track_category != pattern_category {
                    return Err(CoreError::CategoryMismatch {
                        track_category,
                        pattern_category,
                    });
                }

                if target_start_bar
                    .checked_add(length_bars)
                    .is_none_or(|end| end > self.total_bars)
                {
                    return Err(CoreError::BarOutOfRange {
                        start_bar: target_start_bar,
                        length_bars,
                        total_bars: self.total_bars,
                    });
                }

                self.clips.retain(|c| {
                    c.id == clip_id
                        || c.track_id != target_track_id
                        || !c.overlaps(target_start_bar, length_bars)
                });

                let clip = self
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or(CoreError::ClipNotFound(clip_id.0))?;
                clip.track_id = target_track_id;
                clip.start_bar = target_start_bar;

                Ok(CommandOutcome::ClipMoved(clip_id))
            }
            Command::ToggleMute { track_id } => {
                let track = self
                    .track_mut(TrackId(track_id))
                    .ok_or(CoreError::TrackNotFound(track_id))?;
                track.muted = !track.muted;
                Ok(CommandOutcome::None)
            }
            Command::ToggleSolo { track_id } => {
                let track = self
                    .track_mut(TrackId(track_id))
                    .ok_or(CoreError::TrackNotFound(track_id))?;
                track.solo = !track.solo;
                Ok(CommandOutcome::None)
            }
            Command::SetTrackVolume { track_id, volume } => {
                if !volume.is_finite() {
                    return Err(CoreError::InvalidVolume(volume));
                }
                let track = self
                    .track_mut(TrackId(track_id))
                    .ok_or(CoreError::TrackNotFound(track_id))?;
                track.volume = volume.clamp(0.0, 1.0);
                Ok(CommandOutcome::None)
            }
            Command::AddTrack {
                name,
                category,
                instrument_name,
            } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(CoreError::EmptyName);
                }

                let track_id = TrackId(self.next_track_id);
                self.next_track_id = self.next_track_id.saturating_add(1);

                self.tracks.push(Track {
                    id: track_id,
                    name: trimmed.to_string(),
                    category,
                    instrument_name: instrument_name.trim().to_string(),
                    muted: false,
                    solo: false,
                    volume: 0.8,
                });

                Ok(CommandOutcome::TrackAdded(track_id))
            }
            Command::CreatePattern {
                name,
                category,
                bars,
                notes,
                is_ai_generated,
            } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(CoreError::InvalidPatternName);
                }
                if !(1..=8).contains(&bars) {
                    return Err(CoreError::InvalidPatternBars(bars));
                }

                let total_steps = u16::from(DEFAULT_STEPS_PER_BAR) * (bars as u16);
                for note in &notes {
                    if u16::from(note.step) >= total_steps {
                        return Err(CoreError::InvalidNote {
                            reason: format!(
                                "step {} is out of range (0..{total_steps})",
                                note.step
                            ),
                        });
                    }
                    if note.pitch > 127 {
                        return Err(CoreError::InvalidNote {
                            reason: format!("pitch {} is out of range (0..=127)", note.pitch),
                        });
                    }
                    if note.velocity > 127 {
                        return Err(CoreError::InvalidNote {
                            reason: format!("velocity {} is out of range (0..=127)", note.velocity),
                        });
                    }
                }

                let pattern_id = PatternId(self.next_pattern_id);
                self.next_pattern_id = self.next_pattern_id.saturating_add(1);

                self.patterns.push(LoopPattern {
                    id: pattern_id,
                    name: trimmed.to_string(),
                    category,
                    bars,
                    steps_per_bar: DEFAULT_STEPS_PER_BAR,
                    color: category.accent_rgb(),
                    notes,
                    is_ai_generated,
                });

                Ok(CommandOutcome::PatternCreated(pattern_id))
            }
            Command::TogglePatternStep {
                pattern_id,
                step,
                pitch,
            } => {
                let pattern = self
                    .pattern_mut(PatternId(pattern_id))
                    .ok_or(CoreError::PatternNotFound(pattern_id))?;

                if step >= pattern.steps_per_bar {
                    return Err(CoreError::StepOutOfRange {
                        step,
                        max_steps: pattern.steps_per_bar,
                    });
                }

                let active = if pattern.notes.iter().any(|n| n.step == step) {
                    pattern.notes.retain(|n| n.step != step);
                    false
                } else {
                    pattern.notes.push(StepNote {
                        step,
                        pitch,
                        velocity: 108,
                    });
                    pattern.notes.sort_by_key(|n| (n.step, n.pitch));
                    true
                };

                Ok(CommandOutcome::StepToggled {
                    pattern_id: PatternId(pattern_id),
                    active,
                })
            }
            Command::SelectSoundFont(name) => {
                let valid = validate_soundfont_name(&name)?;
                self.soundfont_name = valid.to_string();
                Ok(CommandOutcome::None)
            }
        }
    }
}
