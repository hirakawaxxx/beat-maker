use serde::{Deserialize, Serialize};

pub const BEATS_PER_BAR: u32 = 4;
pub const DEFAULT_STEPS_PER_BAR: u8 = 16;
pub const MIN_BPM: u16 = 40;
pub const MAX_BPM: u16 = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PatternId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TrackId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClipId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Category {
    Drums,
    Bass,
    Chords,
    Lead,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::Drums,
        Category::Bass,
        Category::Chords,
        Category::Lead,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Drums => "DRUMS",
            Category::Bass => "BASS",
            Category::Chords => "CHORDS",
            Category::Lead => "LEAD",
        }
    }

    pub fn as_name(&self) -> &'static str {
        match self {
            Category::Drums => "Drums",
            Category::Bass => "Bass",
            Category::Chords => "Chords",
            Category::Lead => "Lead",
        }
    }

    pub fn parse_name(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "drums" => Ok(Category::Drums),
            "bass" => Ok(Category::Bass),
            "chords" => Ok(Category::Chords),
            "lead" => Ok(Category::Lead),
            other => Err(format!(
                "unknown category '{other}': expected one of Drums, Bass, Chords, Lead"
            )),
        }
    }

    /// Restrained functional RGB accent color per category.
    pub fn accent_rgb(self) -> [u8; 3] {
        match self {
            Category::Drums => [224, 159, 62],   // amber
            Category::Bass => [58, 183, 191],    // cyan
            Category::Chords => [142, 124, 195], // violet
            Category::Lead => [71, 184, 129],    // emerald
        }
    }

    pub fn default_pitch(self) -> u8 {
        match self {
            Category::Drums => 36,  // C2 kick
            Category::Bass => 40,   // E2
            Category::Chords => 60, // C4
            Category::Lead => 72,   // C5
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepNote {
    pub step: u8,
    pub pitch: u8,
    pub velocity: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopPattern {
    pub id: PatternId,
    pub name: String,
    pub category: Category,
    pub bars: u32,
    pub steps_per_bar: u8,
    pub color: [u8; 3],
    pub notes: Vec<StepNote>,
    pub is_ai_generated: bool,
}

impl LoopPattern {
    pub fn total_steps(&self) -> u16 {
        u16::from(self.steps_per_bar).saturating_mul(self.bars.min(u16::MAX as u32) as u16)
    }

    pub fn has_step(&self, step: u8) -> bool {
        self.notes.iter().any(|note| note.step == step)
    }

    pub fn step_velocity(&self, step: u8) -> Option<u8> {
        self.notes
            .iter()
            .filter(|note| note.step == step)
            .map(|note| note.velocity)
            .max()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub category: Category,
    pub instrument_name: String,
    pub muted: bool,
    pub solo: bool,
    pub volume: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedClip {
    pub id: ClipId,
    pub track_id: TrackId,
    pub pattern_id: PatternId,
    pub start_bar: u32,
    pub length_bars: u32,
}

impl PlacedClip {
    pub fn end_bar(&self) -> u32 {
        self.start_bar.saturating_add(self.length_bars)
    }

    pub fn overlaps(&self, start_bar: u32, length_bars: u32) -> bool {
        let other_end = start_bar.saturating_add(length_bars);
        self.start_bar < other_end && start_bar < self.end_bar()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectState {
    pub bpm: u16,
    pub total_bars: u32,
    pub loop_enabled: bool,
    pub is_playing: bool,
    pub playhead_beats: f32,
    pub soundfont_name: String,
    pub patterns: Vec<LoopPattern>,
    pub tracks: Vec<Track>,
    pub clips: Vec<PlacedClip>,
    pub next_pattern_id: u32,
    pub next_track_id: u32,
    pub next_clip_id: u32,
}

impl ProjectState {
    pub fn total_beats(&self) -> f32 {
        self.total_bars.saturating_mul(BEATS_PER_BAR) as f32
    }

    pub fn position_bar_beat(&self) -> (u32, u32) {
        let total = self.total_beats().max(1.0);
        let max_bar = self.total_bars.max(1);
        let max_beat_idx = max_bar.saturating_mul(BEATS_PER_BAR).saturating_sub(1);
        let beat = if self.playhead_beats.is_finite() {
            (self.playhead_beats.clamp(0.0, total).floor() as u32).min(max_beat_idx)
        } else {
            0
        };
        let bar = (beat / BEATS_PER_BAR) + 1;
        let beat_in_bar = (beat % BEATS_PER_BAR) + 1;
        (bar, beat_in_bar)
    }

    pub fn pattern(&self, id: PatternId) -> Option<&LoopPattern> {
        self.patterns.iter().find(|p| p.id == id)
    }

    pub fn pattern_mut(&mut self, id: PatternId) -> Option<&mut LoopPattern> {
        self.patterns.iter_mut().find(|p| p.id == id)
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn clip(&self, id: ClipId) -> Option<&PlacedClip> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn is_track_audible(&self, track_id: TrackId) -> bool {
        let any_solo = self.tracks.iter().any(|t| t.solo);
        match self.track(track_id) {
            Some(track) if any_solo => track.solo,
            Some(track) => !track.muted,
            None => false,
        }
    }

    pub fn demo_preset() -> Self {
        let patterns = vec![
            LoopPattern {
                id: PatternId(1),
                name: "Four on Floor".to_string(),
                category: Category::Drums,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: Category::Drums.accent_rgb(),
                notes: vec![
                    note(0, 36, 118),
                    note(4, 36, 115),
                    note(4, 38, 108),
                    note(8, 36, 118),
                    note(10, 42, 76),
                    note(12, 36, 115),
                    note(12, 38, 110),
                    note(14, 42, 84),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(2),
                name: "Boom Bap".to_string(),
                category: Category::Drums,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: [214, 134, 68],
                notes: vec![
                    note(0, 36, 120),
                    note(2, 42, 70),
                    note(4, 38, 112),
                    note(6, 42, 72),
                    note(7, 36, 94),
                    note(8, 42, 68),
                    note(10, 36, 114),
                    note(12, 38, 115),
                    note(14, 46, 86),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(3),
                name: "Hat Groove".to_string(),
                category: Category::Drums,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: [232, 179, 84],
                notes: vec![
                    note(0, 42, 82),
                    note(2, 42, 60),
                    note(3, 42, 52),
                    note(4, 42, 86),
                    note(6, 46, 92),
                    note(8, 42, 82),
                    note(10, 42, 66),
                    note(11, 42, 58),
                    note(12, 42, 88),
                    note(14, 46, 96),
                    note(15, 42, 64),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(4),
                name: "Sub Pulse".to_string(),
                category: Category::Bass,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: Category::Bass.accent_rgb(),
                notes: vec![
                    note(0, 36, 112),
                    note(3, 36, 90),
                    note(6, 43, 98),
                    note(8, 36, 110),
                    note(11, 41, 92),
                    note(14, 43, 100),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(5),
                name: "Acid Line".to_string(),
                category: Category::Bass,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: [72, 198, 214],
                notes: vec![
                    note(0, 36, 116),
                    note(2, 48, 86),
                    note(3, 39, 98),
                    note(5, 41, 90),
                    note(7, 43, 104),
                    note(8, 36, 112),
                    note(10, 46, 96),
                    note(12, 43, 108),
                    note(14, 48, 100),
                    note(15, 39, 88),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(6),
                name: "Minor Stab".to_string(),
                category: Category::Chords,
                bars: 2,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: Category::Chords.accent_rgb(),
                notes: vec![
                    note(0, 60, 102),
                    note(3, 63, 88),
                    note(6, 67, 94),
                    note(10, 65, 86),
                    note(14, 62, 92),
                ],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(7),
                name: "Warm Pad".to_string(),
                category: Category::Chords,
                bars: 2,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: [164, 144, 216],
                notes: vec![note(0, 57, 84), note(8, 60, 80)],
                is_ai_generated: false,
            },
            LoopPattern {
                id: PatternId(8),
                name: "Pluck Arp".to_string(),
                category: Category::Lead,
                bars: 1,
                steps_per_bar: DEFAULT_STEPS_PER_BAR,
                color: Category::Lead.accent_rgb(),
                notes: vec![
                    note(0, 72, 96),
                    note(2, 75, 82),
                    note(4, 79, 94),
                    note(6, 77, 80),
                    note(8, 84, 100),
                    note(10, 79, 86),
                    note(12, 75, 92),
                    note(14, 72, 84),
                ],
                is_ai_generated: false,
            },
        ];

        let tracks = vec![
            Track {
                id: TrackId(1),
                name: "01 DRUMS".to_string(),
                category: Category::Drums,
                instrument_name: "808 Kit".to_string(),
                muted: false,
                solo: false,
                volume: 0.85,
            },
            Track {
                id: TrackId(2),
                name: "02 PERC".to_string(),
                category: Category::Drums,
                instrument_name: "Analog Perc".to_string(),
                muted: false,
                solo: false,
                volume: 0.68,
            },
            Track {
                id: TrackId(3),
                name: "03 BASS".to_string(),
                category: Category::Bass,
                instrument_name: "Sub Bass".to_string(),
                muted: false,
                solo: false,
                volume: 0.80,
            },
            Track {
                id: TrackId(4),
                name: "04 SYNTH".to_string(),
                category: Category::Chords,
                instrument_name: "Electric Pad".to_string(),
                muted: false,
                solo: false,
                volume: 0.62,
            },
        ];

        let clips = vec![
            // Track 1: Drums (8 bars)
            clip(1, 1, 1, 0, 1),
            clip(2, 1, 1, 1, 1),
            clip(3, 1, 1, 2, 1),
            clip(4, 1, 2, 3, 1),
            clip(5, 1, 1, 4, 1),
            clip(6, 1, 1, 5, 1),
            clip(7, 1, 2, 6, 1),
            clip(8, 1, 2, 7, 1),
            // Track 2: Perc (bars 2..8)
            clip(9, 2, 3, 2, 1),
            clip(10, 2, 3, 3, 1),
            clip(11, 2, 3, 4, 1),
            clip(12, 2, 3, 5, 1),
            clip(13, 2, 3, 6, 1),
            clip(14, 2, 3, 7, 1),
            // Track 3: Bass (8 bars)
            clip(15, 3, 4, 0, 1),
            clip(16, 3, 4, 1, 1),
            clip(17, 3, 4, 2, 1),
            clip(18, 3, 4, 3, 1),
            clip(19, 3, 5, 4, 1),
            clip(20, 3, 4, 5, 1),
            clip(21, 3, 5, 6, 1),
            clip(22, 3, 5, 7, 1),
            // Track 4: Synth / Chords (8 bars)
            clip(23, 4, 7, 0, 2),
            clip(24, 4, 6, 2, 2),
            clip(25, 4, 6, 4, 2),
            clip(26, 4, 7, 6, 2),
        ];

        Self {
            bpm: 120,
            total_bars: 16,
            loop_enabled: true,
            is_playing: false,
            playhead_beats: 0.0,
            soundfont_name: crate::audio::BUILTIN_SYNTH_NAME.to_string(),
            patterns,
            tracks,
            clips,
            next_pattern_id: 9,
            next_track_id: 5,
            next_clip_id: 27,
        }
    }
}

/// Builds a mock loop specification from a free-text prompt (used by the AI loop UI mock).
pub fn draft_pattern_from_prompt(prompt: &str) -> (String, Category, u32, Vec<StepNote>) {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();

    let category = if contains_any(&lower, &["bass", "sub", "808", "acid", "low"]) {
        Category::Bass
    } else if contains_any(&lower, &["chord", "pad", "keys", "rhodes", "piano", "stab"]) {
        Category::Chords
    } else if contains_any(&lower, &["lead", "arp", "melody", "pluck", "synth"]) {
        Category::Lead
    } else {
        Category::Drums
    };

    let dense = contains_any(&lower, &["fast", "dense", "busy", "trap", "roll", "glitch"]);
    let sparse = contains_any(&lower, &["minimal", "sparse", "ambient", "slow", "calm"]);

    let bars = if matches!(category, Category::Chords) && !dense {
        2
    } else {
        1
    };

    let base_pitch = category.default_pitch();
    let notes = match category {
        Category::Drums if dense => vec![
            note(0, 36, 120),
            note(2, 42, 76),
            note(3, 42, 64),
            note(4, 38, 112),
            note(6, 42, 78),
            note(7, 36, 98),
            note(8, 36, 116),
            note(9, 42, 62),
            note(10, 42, 82),
            note(11, 42, 74),
            note(12, 38, 114),
            note(13, 42, 66),
            note(14, 46, 94),
            note(15, 42, 70),
        ],
        Category::Drums if sparse => vec![note(0, 36, 112), note(8, 38, 102), note(14, 42, 74)],
        Category::Drums => vec![
            note(0, 36, 118),
            note(4, 38, 110),
            note(6, 42, 78),
            note(8, 36, 112),
            note(10, 36, 96),
            note(12, 38, 112),
            note(14, 46, 86),
        ],
        Category::Bass if dense => vec![
            note(0, base_pitch, 114),
            note(2, base_pitch, 92),
            note(4, base_pitch + 3, 104),
            note(6, base_pitch + 7, 96),
            note(8, base_pitch, 112),
            note(10, base_pitch + 5, 102),
            note(12, base_pitch + 7, 108),
            note(14, base_pitch + 12, 98),
        ],
        Category::Bass => vec![
            note(0, base_pitch, 112),
            note(3, base_pitch, 88),
            note(8, base_pitch + 3, 104),
            note(12, base_pitch + 7, 100),
        ],
        Category::Chords if sparse => vec![note(0, base_pitch, 86), note(8, base_pitch + 4, 82)],
        Category::Chords => vec![
            note(0, base_pitch, 98),
            note(4, base_pitch + 3, 88),
            note(10, base_pitch + 7, 92),
            note(14, base_pitch + 5, 84),
        ],
        Category::Lead if dense => vec![
            note(0, base_pitch, 100),
            note(1, base_pitch + 3, 76),
            note(3, base_pitch + 7, 92),
            note(4, base_pitch + 12, 104),
            note(6, base_pitch + 10, 88),
            note(8, base_pitch + 7, 96),
            note(10, base_pitch + 5, 86),
            note(12, base_pitch + 3, 94),
            note(14, base_pitch, 90),
        ],
        Category::Lead => vec![
            note(0, base_pitch, 96),
            note(3, base_pitch + 3, 86),
            note(6, base_pitch + 7, 98),
            note(10, base_pitch + 5, 88),
            note(12, base_pitch + 7, 92),
        ],
    };

    let name = if trimmed.is_empty() {
        format!("AI {} Loop", category.label())
    } else {
        let mut s = trimmed
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");
        if s.chars().count() > 18 {
            s = s.chars().take(18).collect();
        }
        format!("AI {s}")
    };

    (name, category, bars, notes)
}

fn contains_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

fn note(step: u8, pitch: u8, velocity: u8) -> StepNote {
    StepNote {
        step,
        pitch,
        velocity,
    }
}

fn clip(id: u32, track_id: u32, pattern_id: u32, start_bar: u32, length_bars: u32) -> PlacedClip {
    PlacedClip {
        id: ClipId(id),
        track_id: TrackId(track_id),
        pattern_id: PatternId(pattern_id),
        start_bar,
        length_bars,
    }
}
