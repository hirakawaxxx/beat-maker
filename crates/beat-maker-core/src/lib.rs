pub mod audio;
pub mod command;
pub mod model;
pub mod persistence;
pub mod views;

#[cfg(feature = "audio-output")]
pub use audio::{AudioEngine, TransportClock};
pub use audio::{
    AudioError, AudioSnapshot, BUILTIN_SYNTH_NAME, ExportReport, FallbackSynth, RenderEngine,
    ScheduledNote, SynthBackend, Synthesizer, category_channel, configure_gm_soundfont,
    default_gm_program, default_note_duration_beats, discover_soundfonts, export_wav,
    load_soundfont_synth,
};
pub use command::{Command, CommandOutcome, CoreError, validate_soundfont_name};
pub use model::{
    BEATS_PER_BAR, Category, ClipId, DEFAULT_STEPS_PER_BAR, LoopPattern, MAX_BPM, MIN_BPM,
    PatternId, PlacedClip, ProjectState, StepNote, Track, TrackId, draft_pattern_from_prompt,
};
pub use persistence::{PersistenceError, load_project_json, save_project_json_atomic};
pub use views::{ClipView, PatternView, ProjectSummary, TrackView};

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
        assert_eq!(state.soundfont_name, BUILTIN_SYNTH_NAME);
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

    #[test]
    fn audio_snapshot_respects_mute_solo_and_sorts() {
        let mut state = ProjectState::demo_preset();
        let full = AudioSnapshot::from_project(&state);
        assert!(!full.notes.is_empty());
        for pair in full.notes.windows(2) {
            assert!(
                pair[0].beat_pos <= pair[1].beat_pos,
                "snapshot notes must be sorted by beat_pos"
            );
        }

        // Mute track 1 (Drums) -> no notes on channel 9 from track 1 (track 2 is also Drums).
        state.apply(Command::ToggleMute { track_id: 1 }).unwrap();
        let muted = AudioSnapshot::from_project(&state);
        assert!(muted.notes.len() < full.notes.len());

        // Solo track 3 (Bass) -> only channel 0 notes remain.
        state.apply(Command::ToggleSolo { track_id: 3 }).unwrap();
        let soloed = AudioSnapshot::from_project(&state);
        assert!(!soloed.notes.is_empty());
        assert!(soloed.notes.iter().all(|n| n.channel == 0));
    }

    #[test]
    fn audio_snapshot_clamps_clip_at_timeline_end() {
        let mut state = ProjectState::demo_preset();
        state.clips.clear();
        // Place 2-bar Chords pattern 6 at bar 15 -> clamped to length_bars == 1.
        state
            .apply(Command::PlaceClip {
                track_id: 4,
                pattern_id: 6,
                start_bar: 15,
            })
            .unwrap();
        let snap = AudioSnapshot::from_project(&state);
        assert!(!snap.notes.is_empty());
        let total_beats = snap.total_beats();
        assert!(snap.notes.iter().all(|n| n.beat_pos < total_beats));
        assert!(snap.notes.iter().all(|n| n.beat_pos >= 60.0));
    }

    #[test]
    fn fallback_synth_renders_all_categories_within_bounds() {
        let sample_rate = 44_100;
        let test_cases = [
            (Category::Drums, 36), // Kick
            (Category::Drums, 38), // Snare
            (Category::Drums, 42), // Closed Hat
            (Category::Drums, 46), // Open Hat
            (Category::Drums, 39), // Clap
            (Category::Bass, 36),
            (Category::Chords, 60),
            (Category::Lead, 72),
        ];

        for (category, pitch) in test_cases {
            let mut synth = FallbackSynth::new(sample_rate);
            synth.note_on(category, pitch, 110, 0.9);
            let mut left = vec![0.0_f32; 4096];
            let mut right = vec![0.0_f32; 4096];
            synth.render(&mut left, &mut right);

            let peak = left
                .iter()
                .chain(right.iter())
                .fold(0.0_f32, |acc, s| acc.max(s.abs()));
            assert!(
                peak > 0.01,
                "expected non-zero audio for {category:?} pitch {pitch}, got peak {peak}"
            );
            assert!(
                peak <= 1.0,
                "expected peak <= 1.0 for {category:?} pitch {pitch}, got peak {peak}"
            );
        }
    }

    #[test]
    fn render_engine_plays_stops_and_loops() {
        let sample_rate = 22_050;
        let mut project = ProjectState::demo_preset();
        project.total_bars = 1; // 4 beats = 2 seconds at 120 BPM
        project.loop_enabled = false;
        project.clips.retain(|c| c.start_bar == 0);

        let snap = AudioSnapshot::from_project(&project);
        let mut engine = RenderEngine::new(
            sample_rate,
            snap,
            SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
        );
        engine.set_playing(true);

        let mut left = vec![0.0_f32; 1024];
        let mut right = vec![0.0_f32; 1024];
        let mut peak = 0.0_f32;

        // Render 2.5 seconds -> should finish and stop at beat 4.0.
        for _ in 0..60 {
            engine.render_block(&mut left, &mut right);
            for s in left.iter().chain(right.iter()) {
                peak = peak.max(s.abs());
            }
        }

        assert!(peak > 0.05, "expected non-zero rendered peak, got {peak}");
        assert!(peak <= 1.0, "expected peak <= 1.0, got {peak}");
        assert!(!engine.is_playing());
        assert!((engine.playhead_beats() - 4.0).abs() < 1e-6);

        // Now test looping wraps cleanly past 4 beats.
        let mut loop_snap = AudioSnapshot::from_project(&project);
        loop_snap.loop_enabled = true;
        engine.replace_snapshot(Box::new(loop_snap));
        engine.seek_beat(0.0);
        engine.set_playing(true);

        for _ in 0..60 {
            engine.render_block(&mut left, &mut right);
        }
        assert!(engine.is_playing());
        assert!(engine.playhead_beats() >= 0.0 && engine.playhead_beats() < 4.0);
    }

    #[test]
    fn export_wav_writes_valid_stereo_16bit_file() {
        let mut project = ProjectState::demo_preset();
        project.total_bars = 1;
        project.clips.retain(|c| c.start_bar == 0);

        let temp_path =
            std::env::temp_dir().join(format!("beat_maker_test_{}.wav", std::process::id()));
        let report = export_wav(&project, &temp_path, 22_050, None).unwrap();
        assert_eq!(report.sample_rate, 22_050);
        assert!(report.frames > 22_050);

        let mut reader = hound::WavReader::open(&temp_path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 22_050);
        assert_eq!(spec.bits_per_sample, 16);

        let max_sample = reader
            .samples::<i16>()
            .filter_map(Result::ok)
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_sample > 500,
            "expected audible WAV samples, got {max_sample}"
        );

        let _ = std::fs::remove_file(&temp_path);
    }

    #[test]
    fn missing_soundfont_returns_error_without_panic() {
        let project = ProjectState::demo_preset();
        let missing_sf2 = std::env::temp_dir().join("does_not_exist_beat_maker_test.sf2");
        let wav_path =
            std::env::temp_dir().join(format!("beat_maker_missing_sf2_{}.wav", std::process::id()));

        let err = load_soundfont_synth(&missing_sf2, 44_100).unwrap_err();
        assert!(matches!(err, AudioError::Io(_)));

        let err = export_wav(&project, &wav_path, 44_100, Some(&missing_sf2)).unwrap_err();
        assert!(matches!(err, AudioError::Io(_)));
        assert!(!wav_path.exists());
    }

    #[test]
    fn discover_soundfonts_sorts_and_filters_sf2() {
        let dir =
            std::env::temp_dir().join(format!("beat_maker_sf_discover_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("zeta.sf2"), b"fake").unwrap();
        std::fs::write(dir.join("Alpha.SF2"), b"fake").unwrap();
        std::fs::write(dir.join("readme.txt"), b"ignore").unwrap();

        let found = discover_soundfonts(&dir);
        let names: Vec<String> = found
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .collect();
        assert_eq!(names, vec!["Alpha.SF2", "zeta.sf2"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_snapshot_from_pattern_preview_schedules_and_renders() {
        let project = ProjectState::demo_preset();
        let pattern = project.patterns.first().unwrap();
        let snap = AudioSnapshot::from_pattern_preview(pattern, 120);

        assert_eq!(snap.bpm, 120);
        assert_eq!(snap.total_bars, pattern.bars.max(1));
        assert!(snap.loop_enabled);
        assert!(!snap.notes.is_empty());
        assert_eq!(snap.notes.len(), pattern.notes.len());

        let expected_channel = category_channel(pattern.category);
        assert!(snap.notes.iter().all(|n| n.channel == expected_channel));
        assert!(
            snap.notes
                .iter()
                .all(|n| (n.gain - 0.9).abs() < f32::EPSILON)
        );
        for pair in snap.notes.windows(2) {
            assert!(pair[0].beat_pos <= pair[1].beat_pos);
        }

        let sample_rate = 22_050;
        let mut engine = RenderEngine::new(
            sample_rate,
            snap,
            SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
        );
        engine.set_playing(true);

        let mut left = vec![0.0_f32; 1024];
        let mut right = vec![0.0_f32; 1024];
        let mut peak = 0.0_f32;
        for _ in 0..10 {
            engine.render_block(&mut left, &mut right);
            for s in left.iter().chain(right.iter()) {
                peak = peak.max(s.abs());
            }
        }
        assert!(
            peak > 0.01,
            "expected non-zero preview audio peak, got {peak}"
        );
    }

    #[test]
    fn select_soundfont_rejects_path_traversal() {
        let mut state = ProjectState::demo_preset();
        for bad in [
            "/dev/zero",
            "../secret.sf2",
            "a/b.sf2",
            "a\\b.sf2",
            "..",
            ".",
        ] {
            let err = state
                .apply(Command::SelectSoundFont(bad.to_string()))
                .unwrap_err();
            assert!(
                matches!(err, CoreError::InvalidSoundFontName(_)),
                "expected InvalidSoundFontName for {bad:?}, got {err:?}"
            );
        }

        state
            .apply(Command::SelectSoundFont(BUILTIN_SYNTH_NAME.to_string()))
            .unwrap();
        assert_eq!(state.soundfont_name, BUILTIN_SYNTH_NAME);
        assert_eq!(validate_soundfont_name("Kit.sf2").unwrap(), "Kit.sf2");
    }

    #[test]
    fn create_pattern_rejects_out_of_range_notes() {
        let mut state = ProjectState::demo_preset();
        let cases = [
            StepNote {
                step: 16,
                pitch: 60,
                velocity: 100,
            },
            StepNote {
                step: 0,
                pitch: 128,
                velocity: 100,
            },
            StepNote {
                step: 0,
                pitch: 60,
                velocity: 128,
            },
        ];

        for bad_note in cases {
            let err = state
                .apply(Command::CreatePattern {
                    name: "Bad".to_string(),
                    category: Category::Lead,
                    bars: 1,
                    notes: vec![bad_note],
                    is_ai_generated: false,
                })
                .unwrap_err();
            assert!(
                matches!(err, CoreError::InvalidNote { .. }),
                "expected InvalidNote for {bad_note:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn export_wav_rejects_low_sample_rate() {
        let project = ProjectState::demo_preset();
        let wav_path =
            std::env::temp_dir().join(format!("beat_maker_low_sr_{}.wav", std::process::id()));
        let err = export_wav(&project, &wav_path, 4_000, None).unwrap_err();
        assert!(matches!(err, AudioError::InvalidSampleRate(4_000)));
        assert!(!wav_path.exists());
    }

    #[test]
    fn position_bar_beat_clamps_end_of_song() {
        let mut state = ProjectState::demo_preset();
        state.playhead_beats = state.total_beats();
        assert_eq!(state.position_bar_beat(), (16, 4));

        state.playhead_beats = 0.0;
        assert_eq!(state.position_bar_beat(), (1, 1));
    }
}
