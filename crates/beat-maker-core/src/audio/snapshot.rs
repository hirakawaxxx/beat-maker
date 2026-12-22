use crate::model::{BEATS_PER_BAR, Category, LoopPattern, MAX_BPM, MIN_BPM, ProjectState};

/// A single note event flattened onto the project beat timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduledNote {
    pub beat_pos: f64,
    pub duration_beats: f64,
    pub channel: u8,
    pub category: Category,
    pub pitch: u8,
    pub velocity: u8,
    pub gain: f32,
}

/// Immutable, chronologically sorted snapshot of the project for the audio thread.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSnapshot {
    pub bpm: u16,
    pub total_bars: u32,
    pub loop_enabled: bool,
    pub notes: Vec<ScheduledNote>,
}

/// Maps a track category to its MIDI channel (GM Drums use channel 9).
pub fn category_channel(category: Category) -> u8 {
    match category {
        Category::Drums => 9,
        Category::Bass => 0,
        Category::Chords => 1,
        Category::Lead => 2,
    }
}

/// Default General MIDI program number for each melodic category.
/// Drums use channel 9 (bank 128 percussion kit).
pub fn default_gm_program(category: Category) -> u8 {
    match category {
        Category::Drums => 0,
        Category::Bass => 38,  // Synth Bass 1
        Category::Chords => 4, // Electric Piano 1
        Category::Lead => 80,  // Square Lead
    }
}

/// Default note duration in beats for each category.
pub fn default_note_duration_beats(category: Category) -> f64 {
    match category {
        Category::Drums => 0.25,
        Category::Bass => 0.45,
        Category::Chords => 1.5,
        Category::Lead => 0.4,
    }
}

impl AudioSnapshot {
    pub fn total_beats(&self) -> f64 {
        f64::from(self.total_bars) * f64::from(BEATS_PER_BAR)
    }

    /// Builds a sorted, mute/solo-filtered note schedule from the current project state.
    pub fn from_project(project: &ProjectState) -> Self {
        let mut notes = Vec::new();
        let beats_per_bar = f64::from(BEATS_PER_BAR);

        for clip in &project.clips {
            if clip.start_bar >= project.total_bars || clip.length_bars == 0 {
                continue;
            }
            if !project.is_track_audible(clip.track_id) {
                continue;
            }
            let Some(track) = project.track(clip.track_id) else {
                continue;
            };
            let gain = if track.volume.is_finite() {
                track.volume.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if gain <= 0.0 {
                continue;
            }
            let Some(pattern) = project.pattern(clip.pattern_id) else {
                continue;
            };
            if pattern.bars == 0 || pattern.steps_per_bar == 0 {
                continue;
            }

            let effective_len_bars = clip
                .length_bars
                .min(project.total_bars.saturating_sub(clip.start_bar));
            let clip_start_beats = f64::from(clip.start_bar) * beats_per_bar;
            let clip_end_beats =
                f64::from(clip.start_bar.saturating_add(effective_len_bars)) * beats_per_bar;
            let pattern_beats = f64::from(pattern.bars) * beats_per_bar;
            let steps_per_beat = f64::from(pattern.steps_per_bar) / beats_per_bar;
            let channel = category_channel(track.category);
            let duration_beats = default_note_duration_beats(track.category);

            let mut rep_start = clip_start_beats;
            while rep_start < clip_end_beats {
                for step_note in &pattern.notes {
                    let beat_pos = rep_start + f64::from(step_note.step) / steps_per_beat;
                    if beat_pos >= clip_start_beats && beat_pos < clip_end_beats {
                        notes.push(ScheduledNote {
                            beat_pos,
                            duration_beats,
                            channel,
                            category: track.category,
                            pitch: step_note.pitch.min(127),
                            velocity: step_note.velocity.min(127),
                            gain,
                        });
                    }
                }
                rep_start += pattern_beats;
            }
        }

        notes.sort_by(|a, b| {
            a.beat_pos
                .total_cmp(&b.beat_pos)
                .then_with(|| a.channel.cmp(&b.channel))
                .then_with(|| a.pitch.cmp(&b.pitch))
        });

        Self {
            bpm: project.bpm.clamp(MIN_BPM, MAX_BPM),
            total_bars: project.total_bars,
            loop_enabled: project.loop_enabled,
            notes,
        }
    }

    /// Builds a looping single-pattern preview snapshot for library auditioning.
    pub fn from_pattern_preview(pattern: &LoopPattern, bpm: u16) -> Self {
        let total_bars = pattern.bars.max(1);
        let mut notes = Vec::new();

        if pattern.steps_per_bar > 0 {
            let beats_per_bar = f64::from(BEATS_PER_BAR);
            let total_beats = f64::from(total_bars) * beats_per_bar;
            let steps_per_beat = f64::from(pattern.steps_per_bar) / beats_per_bar;
            let channel = category_channel(pattern.category);
            let duration_beats = default_note_duration_beats(pattern.category);

            for step_note in &pattern.notes {
                let beat_pos = f64::from(step_note.step) / steps_per_beat;
                if beat_pos >= 0.0 && beat_pos < total_beats {
                    notes.push(ScheduledNote {
                        beat_pos,
                        duration_beats,
                        channel,
                        category: pattern.category,
                        pitch: step_note.pitch.min(127),
                        velocity: step_note.velocity.min(127),
                        gain: 0.9,
                    });
                }
            }

            notes.sort_by(|a, b| {
                a.beat_pos
                    .total_cmp(&b.beat_pos)
                    .then_with(|| a.channel.cmp(&b.channel))
                    .then_with(|| a.pitch.cmp(&b.pitch))
            });
        }

        Self {
            bpm: bpm.clamp(MIN_BPM, MAX_BPM),
            total_bars,
            loop_enabled: true,
            notes,
        }
    }
}
