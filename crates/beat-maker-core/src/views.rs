use serde::Serialize;

use crate::model::{LoopPattern, PlacedClip, ProjectState, StepNote, Track};

#[derive(Debug, Clone, Serialize)]
pub struct TrackView {
    pub id: u32,
    pub name: String,
    pub category: &'static str,
    pub instrument_name: String,
    pub muted: bool,
    pub solo: bool,
    pub volume: f32,
    pub audible: bool,
}

impl TrackView {
    pub fn from_track(track: &Track, project: &ProjectState) -> Self {
        Self {
            id: track.id.0,
            name: track.name.clone(),
            category: track.category.as_name(),
            instrument_name: track.instrument_name.clone(),
            muted: track.muted,
            solo: track.solo,
            volume: track.volume,
            audible: project.is_track_audible(track.id),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PatternView {
    pub id: u32,
    pub name: String,
    pub category: &'static str,
    pub bars: u32,
    pub steps_per_bar: u8,
    pub notes: Vec<StepNote>,
    pub is_ai_generated: bool,
}

impl PatternView {
    pub fn from_pattern(pattern: &LoopPattern) -> Self {
        Self {
            id: pattern.id.0,
            name: pattern.name.clone(),
            category: pattern.category.as_name(),
            bars: pattern.bars,
            steps_per_bar: pattern.steps_per_bar,
            notes: pattern.notes.clone(),
            is_ai_generated: pattern.is_ai_generated,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipView {
    pub id: u32,
    pub track_id: u32,
    pub pattern_id: u32,
    pub start_bar: u32,
    pub length_bars: u32,
}

impl ClipView {
    pub fn from_clip(clip: &PlacedClip) -> Self {
        Self {
            id: clip.id.0,
            track_id: clip.track_id.0,
            pattern_id: clip.pattern_id.0,
            start_bar: clip.start_bar,
            length_bars: clip.length_bars,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    pub bpm: u16,
    pub total_bars: u32,
    pub loop_enabled: bool,
    pub soundfont_name: String,
    pub tracks: Vec<TrackView>,
    pub patterns: Vec<PatternView>,
    pub clips: Vec<ClipView>,
}

impl ProjectSummary {
    pub fn from_project(project: &ProjectState) -> Self {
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
            patterns: project
                .patterns
                .iter()
                .map(PatternView::from_pattern)
                .collect(),
            clips: project.clips.iter().map(ClipView::from_clip).collect(),
        }
    }
}
