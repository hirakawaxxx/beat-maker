pub mod command;
pub mod model;

pub use command::{Command, CommandOutcome, CoreError};
pub use model::{
    BEATS_PER_BAR, Category, ClipId, DEFAULT_STEPS_PER_BAR, LoopPattern, MAX_BPM, MIN_BPM,
    PatternId, PlacedClip, ProjectState, StepNote, Track, TrackId, draft_pattern_from_prompt,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_preset_has_expected_layout() {
        let state = ProjectState::demo_preset();
        assert_eq!(state.bpm, 120);
        assert_eq!(state.total_bars, 16);
        assert!(state.loop_enabled);
        assert!(!state.is_playing);
        assert_eq!(state.soundfont_name, "GM_Standard.sf2");
        assert_eq!(state.tracks.len(), 4);
        assert_eq!(state.patterns.len(), 8);
        assert_eq!(state.next_track_id, 5);
        assert!(!state.clips.is_empty());
        assert_eq!(state.position_bar_beat(), (1, 1));
        assert!(state.patterns.iter().all(|p| !p.is_ai_generated));
        for clip in &state.clips {
            let track = state.track(clip.track_id).unwrap();
            let pattern = state.pattern(clip.pattern_id).unwrap();
            assert_eq!(
                track.category, pattern.category,
                "clip {} category mismatch",
                clip.id.0
            );
        }
    }

    #[test]
    fn transport_commands_work() {
        let mut state = ProjectState::demo_preset();

        state.apply(Command::TogglePlay).unwrap();
        assert!(state.is_playing);

        state.apply(Command::SeekBeat(5.5)).unwrap();
        assert!((state.playhead_beats - 5.5).abs() < f32::EPSILON);
        assert_eq!(state.position_bar_beat(), (2, 2));

        state.apply(Command::Stop).unwrap();
        assert!(!state.is_playing);
        assert_eq!(state.playhead_beats, 0.0);

        state.apply(Command::ToggleLoop).unwrap();
        assert!(!state.loop_enabled);
    }

    #[test]
    fn bpm_validation() {
        let mut state = ProjectState::demo_preset();
        state.apply(Command::SetBpm(140)).unwrap();
        assert_eq!(state.bpm, 140);

        let err = state.apply(Command::SetBpm(20)).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBpm { bpm: 20, .. }));

        let err = state.apply(Command::SetBpm(300)).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBpm { bpm: 300, .. }));
    }

    #[test]
    fn seek_clamps_and_rejects_nan() {
        let mut state = ProjectState::demo_preset();
        state.apply(Command::SeekBeat(-4.0)).unwrap();
        assert_eq!(state.playhead_beats, 0.0);

        state.apply(Command::SeekBeat(999.0)).unwrap();
        assert_eq!(state.playhead_beats, state.total_beats());

        let err = state.apply(Command::SeekBeat(f32::NAN)).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBeat(_)));
    }

    #[test]
    fn advance_playhead_loops_when_enabled() {
        let mut state = ProjectState::demo_preset();
        state.bpm = 120; // 2 beats/sec
        state.loop_enabled = true;
        state.is_playing = true;
        state.playhead_beats = 63.0; // total = 64 beats

        state
            .apply(Command::AdvancePlayhead { delta_seconds: 1.0 })
            .unwrap();
        assert!(state.is_playing);
        assert!((state.playhead_beats - 1.0).abs() < 1e-4);
    }

    #[test]
    fn advance_playhead_stops_at_end_when_loop_disabled() {
        let mut state = ProjectState::demo_preset();
        state.bpm = 120;
        state.loop_enabled = false;
        state.is_playing = true;
        state.playhead_beats = 63.5;

        state
            .apply(Command::AdvancePlayhead { delta_seconds: 1.0 })
            .unwrap();
        assert!(!state.is_playing);
        assert!((state.playhead_beats - 64.0).abs() < 1e-4);
    }

    #[test]
    fn advance_playhead_rejects_negative_delta_and_ignores_paused() {
        let mut state = ProjectState::demo_preset();
        let err = state
            .apply(Command::AdvancePlayhead {
                delta_seconds: -0.1,
            })
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidDeltaSeconds(_)));

        state
            .apply(Command::AdvancePlayhead { delta_seconds: 2.0 })
            .unwrap();
        assert_eq!(state.playhead_beats, 0.0);
    }

    #[test]
    fn place_and_replace_overlapping_clip() {
        let mut state = ProjectState::demo_preset();
        // Create a 2-bar Drums pattern and place on track 1 at bar 0 to replace bars 0 and 1.
        let CommandOutcome::PatternCreated(two_bar_drums) = state
            .apply(Command::CreatePattern {
                name: "Two Bar Break".to_string(),
                category: Category::Drums,
                bars: 2,
                notes: vec![StepNote {
                    step: 0,
                    pitch: 36,
                    velocity: 110,
                }],
                is_ai_generated: false,
            })
            .unwrap()
        else {
            panic!("expected PatternCreated");
        };

        let before = state
            .clips
            .iter()
            .filter(|c| c.track_id == TrackId(1) && c.overlaps(0, 2))
            .count();
        assert_eq!(before, 2);

        let outcome = state
            .apply(Command::PlaceClip {
                track_id: 1,
                pattern_id: two_bar_drums.0,
                start_bar: 0,
            })
            .unwrap();

        let CommandOutcome::ClipPlaced(new_id) = outcome else {
            panic!("expected ClipPlaced");
        };

        let overlapping: Vec<_> = state
            .clips
            .iter()
            .filter(|c| c.track_id == TrackId(1) && c.overlaps(0, 2))
            .collect();
        assert_eq!(overlapping.len(), 1);
        assert_eq!(overlapping[0].id, new_id);
        assert_eq!(overlapping[0].length_bars, 2);

        state
            .apply(Command::RemoveClip { clip_id: new_id.0 })
            .unwrap();
        assert!(state.clips.iter().all(|c| c.id != new_id));
    }

    #[test]
    fn place_clip_errors_and_clamps_length_at_timeline_end() {
        let mut state = ProjectState::demo_preset();
        assert!(matches!(
            state.apply(Command::PlaceClip {
                track_id: 99,
                pattern_id: 1,
                start_bar: 0,
            }),
            Err(CoreError::TrackNotFound(99))
        ));
        assert!(matches!(
            state.apply(Command::PlaceClip {
                track_id: 1,
                pattern_id: 99,
                start_bar: 0,
            }),
            Err(CoreError::PatternNotFound(99))
        ));
        assert!(matches!(
            state.apply(Command::PlaceClip {
                track_id: 1,
                pattern_id: 1,
                start_bar: 16,
            }),
            Err(CoreError::StartBarOutOfBounds {
                start_bar: 16,
                total_bars: 16
            })
        ));
        assert!(matches!(
            state.apply(Command::RemoveClip { clip_id: 9999 }),
            Err(CoreError::ClipNotFound(9999))
        ));

        // Placing 2-bar Chords pattern at bar 15 on Chords track 4 clamps to 1 bar.
        let CommandOutcome::ClipPlaced(cid) = state
            .apply(Command::PlaceClip {
                track_id: 4,
                pattern_id: 6,
                start_bar: 15,
            })
            .unwrap()
        else {
            panic!("expected ClipPlaced");
        };
        let placed = state.clips.iter().find(|c| c.id == cid).unwrap();
        assert_eq!(placed.length_bars, 1);
    }

    #[test]
    fn track_mixer_commands() {
        let mut state = ProjectState::demo_preset();
        state.apply(Command::ToggleMute { track_id: 1 }).unwrap();
        assert!(state.track(TrackId(1)).unwrap().muted);
        assert!(!state.is_track_audible(TrackId(1)));

        state.apply(Command::ToggleSolo { track_id: 1 }).unwrap();
        assert!(state.track(TrackId(1)).unwrap().solo);
        assert!(state.is_track_audible(TrackId(1)));
        assert!(!state.is_track_audible(TrackId(2)));

        state
            .apply(Command::SetTrackVolume {
                track_id: 1,
                volume: 1.5,
            })
            .unwrap();
        assert_eq!(state.track(TrackId(1)).unwrap().volume, 1.0);

        assert!(matches!(
            state.apply(Command::SetTrackVolume {
                track_id: 1,
                volume: f32::INFINITY,
            }),
            Err(CoreError::InvalidVolume(_))
        ));
    }

    #[test]
    fn create_pattern_and_toggle_step() {
        let mut state = ProjectState::demo_preset();
        let CommandOutcome::PatternCreated(pid) = state
            .apply(Command::CreatePattern {
                name: "Test Loop".to_string(),
                category: Category::Lead,
                bars: 1,
                notes: vec![StepNote {
                    step: 0,
                    pitch: 72,
                    velocity: 100,
                }],
                is_ai_generated: true,
            })
            .unwrap()
        else {
            panic!("expected PatternCreated");
        };
        assert!(state.pattern(pid).unwrap().is_ai_generated);

        let CommandOutcome::PatternCreated(manual_pid) = state
            .apply(Command::CreatePattern {
                name: "Manual Loop".to_string(),
                category: Category::Lead,
                bars: 1,
                notes: vec![],
                is_ai_generated: false,
            })
            .unwrap()
        else {
            panic!("expected PatternCreated");
        };
        assert!(!state.pattern(manual_pid).unwrap().is_ai_generated);

        // Toggle step 4 on
        let outcome = state
            .apply(Command::TogglePatternStep {
                pattern_id: pid.0,
                step: 4,
                pitch: 72,
            })
            .unwrap();
        assert_eq!(
            outcome,
            CommandOutcome::StepToggled {
                pattern_id: pid,
                active: true
            }
        );
        assert!(state.pattern(pid).unwrap().has_step(4));

        // Toggle step 0 off
        let outcome = state
            .apply(Command::TogglePatternStep {
                pattern_id: pid.0,
                step: 0,
                pitch: 72,
            })
            .unwrap();
        assert_eq!(
            outcome,
            CommandOutcome::StepToggled {
                pattern_id: pid,
                active: false
            }
        );
        assert!(!state.pattern(pid).unwrap().has_step(0));

        assert!(matches!(
            state.apply(Command::TogglePatternStep {
                pattern_id: pid.0,
                step: 16,
                pitch: 72,
            }),
            Err(CoreError::StepOutOfRange {
                step: 16,
                max_steps: 16
            })
        ));
    }

    #[test]
    fn select_soundfont_and_validation() {
        let mut state = ProjectState::demo_preset();
        state
            .apply(Command::SelectSoundFont("TR808_Kit.sf2".to_string()))
            .unwrap();
        assert_eq!(state.soundfont_name, "TR808_Kit.sf2");

        assert!(matches!(
            state.apply(Command::SelectSoundFont("   ".to_string())),
            Err(CoreError::EmptySoundFontName)
        ));
    }

    #[test]
    fn draft_pattern_infers_category() {
        let (_, cat, _, notes) = draft_pattern_from_prompt("dark acid bassline");
        assert_eq!(cat, Category::Bass);
        assert!(!notes.is_empty());

        let (_, cat, _, notes) = draft_pattern_from_prompt("warm rhodes chord pad");
        assert_eq!(cat, Category::Chords);
        assert!(!notes.is_empty());
    }

    #[test]
    fn move_clip_within_same_track() {
        let mut state = ProjectState::demo_preset();
        // Clip 1 is on Track 1, bar 0, length 1. Bar 10 is empty.
        let outcome = state
            .apply(Command::MoveClip {
                clip_id: ClipId(1),
                target_track_id: TrackId(1),
                target_start_bar: 10,
            })
            .unwrap();
        assert_eq!(outcome, CommandOutcome::ClipMoved(ClipId(1)));

        let moved = state.clip(ClipId(1)).unwrap();
        assert_eq!(moved.track_id, TrackId(1));
        assert_eq!(moved.start_bar, 10);
        assert_eq!(moved.length_bars, 1);
        assert!(
            state
                .clips
                .iter()
                .all(|c| !(c.track_id == TrackId(1) && c.start_bar == 0))
        );
    }

    #[test]
    fn move_clip_across_tracks() {
        let mut state = ProjectState::demo_preset();
        // Clip 1 is on Track 1, bar 0, length 1. Track 2 bar 0 is empty.
        let outcome = state
            .apply(Command::MoveClip {
                clip_id: ClipId(1),
                target_track_id: TrackId(2),
                target_start_bar: 0,
            })
            .unwrap();
        assert_eq!(outcome, CommandOutcome::ClipMoved(ClipId(1)));

        let moved = state.clip(ClipId(1)).unwrap();
        assert_eq!(moved.track_id, TrackId(2));
        assert_eq!(moved.start_bar, 0);
    }

    #[test]
    fn move_clip_replaces_overlapping_without_deleting_self() {
        let mut state = ProjectState::demo_preset();
        // Clip 23 is on Track 4, start_bar 0, length 2.
        // Clip 24 is on Track 4, start_bar 2, length 2.
        // Moving Clip 23 to bar 1 overlaps both its own old range and Clip 24.
        let outcome = state
            .apply(Command::MoveClip {
                clip_id: ClipId(23),
                target_track_id: TrackId(4),
                target_start_bar: 1,
            })
            .unwrap();
        assert_eq!(outcome, CommandOutcome::ClipMoved(ClipId(23)));

        let moved = state.clip(ClipId(23)).unwrap();
        assert_eq!(moved.track_id, TrackId(4));
        assert_eq!(moved.start_bar, 1);
        assert_eq!(moved.length_bars, 2);
        assert!(state.clip(ClipId(24)).is_none());

        // Also verify moving onto a different track of the same category removes all overlapping clips there.
        let CommandOutcome::PatternCreated(two_bar_drums) = state
            .apply(Command::CreatePattern {
                name: "Drum Fill 2B".to_string(),
                category: Category::Drums,
                bars: 2,
                notes: vec![StepNote {
                    step: 0,
                    pitch: 36,
                    velocity: 112,
                }],
                is_ai_generated: false,
            })
            .unwrap()
        else {
            panic!("expected PatternCreated");
        };
        let CommandOutcome::ClipPlaced(fill_clip) = state
            .apply(Command::PlaceClip {
                track_id: 2,
                pattern_id: two_bar_drums.0,
                start_bar: 0,
            })
            .unwrap()
        else {
            panic!("expected ClipPlaced");
        };
        // Track 1 has clips at bar 1 (Clip 2) and bar 2 (Clip 3).
        state
            .apply(Command::MoveClip {
                clip_id: fill_clip,
                target_track_id: TrackId(1),
                target_start_bar: 1,
            })
            .unwrap();
        assert!(state.clip(fill_clip).is_some());
        assert!(state.clip(ClipId(2)).is_none());
        assert!(state.clip(ClipId(3)).is_none());
    }

    #[test]
    fn add_track_defaults_and_validation() {
        let mut state = ProjectState::demo_preset();
        let initial_len = state.tracks.len();

        assert!(matches!(
            state.apply(Command::AddTrack {
                name: "   ".to_string(),
                category: Category::Lead,
                instrument_name: "Mono Lead".to_string(),
            }),
            Err(CoreError::EmptyName)
        ));
        assert_eq!(state.tracks.len(), initial_len);

        let outcome = state
            .apply(Command::AddTrack {
                name: " 05 LEAD ".to_string(),
                category: Category::Lead,
                instrument_name: "Mono Lead".to_string(),
            })
            .unwrap();
        let CommandOutcome::TrackAdded(tid) = outcome else {
            panic!("expected TrackAdded");
        };
        assert_eq!(tid, TrackId(5));
        assert_eq!(state.next_track_id, 6);
        assert_eq!(state.tracks.len(), initial_len + 1);

        let added = state.track(tid).unwrap();
        assert_eq!(added.name, "05 LEAD");
        assert_eq!(added.category, Category::Lead);
        assert_eq!(added.instrument_name, "Mono Lead");
        assert!(!added.muted);
        assert!(!added.solo);
        assert!((added.volume - 0.8).abs() < f32::EPSILON);
    }

    #[test]
    fn category_mismatch_rejected_on_place_and_move() {
        let mut state = ProjectState::demo_preset();

        // Pattern 4 is Bass, Track 1 is Drums.
        assert_eq!(
            state.apply(Command::PlaceClip {
                track_id: 1,
                pattern_id: 4,
                start_bar: 10,
            }),
            Err(CoreError::CategoryMismatch {
                track_category: Category::Drums,
                pattern_category: Category::Bass,
            })
        );

        // Clip 1 is Drums (Track 1, bar 0), Track 3 is Bass.
        assert_eq!(
            state.apply(Command::MoveClip {
                clip_id: ClipId(1),
                target_track_id: TrackId(3),
                target_start_bar: 10,
            }),
            Err(CoreError::CategoryMismatch {
                track_category: Category::Bass,
                pattern_category: Category::Drums,
            })
        );
        let clip = state.clip(ClipId(1)).unwrap();
        assert_eq!(clip.track_id, TrackId(1));
        assert_eq!(clip.start_bar, 0);
    }

    #[test]
    fn move_clip_validation_errors() {
        let mut state = ProjectState::demo_preset();

        assert!(matches!(
            state.apply(Command::MoveClip {
                clip_id: ClipId(9999),
                target_track_id: TrackId(1),
                target_start_bar: 0,
            }),
            Err(CoreError::ClipNotFound(9999))
        ));

        assert!(matches!(
            state.apply(Command::MoveClip {
                clip_id: ClipId(1),
                target_track_id: TrackId(99),
                target_start_bar: 0,
            }),
            Err(CoreError::TrackNotFound(99))
        ));

        // Clip 23 has length 2; bar 15 would end at 17 > 16.
        assert!(matches!(
            state.apply(Command::MoveClip {
                clip_id: ClipId(23),
                target_track_id: TrackId(4),
                target_start_bar: 15,
            }),
            Err(CoreError::BarOutOfRange {
                start_bar: 15,
                length_bars: 2,
                total_bars: 16,
            })
        ));

        // Overflow guard.
        assert!(matches!(
            state.apply(Command::MoveClip {
                clip_id: ClipId(23),
                target_track_id: TrackId(4),
                target_start_bar: u32::MAX,
            }),
            Err(CoreError::BarOutOfRange {
                start_bar: u32::MAX,
                length_bars: 2,
                total_bars: 16,
            })
        ));
    }
}
