use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

use crate::audio::AudioError;
use crate::audio::fallback_synth::FallbackSynth;
use crate::audio::snapshot::{AudioSnapshot, category_channel, default_gm_program};
use crate::model::{Category, MAX_BPM, MIN_BPM};

const SCRATCH_FRAMES: usize = 512;
const MAX_ACTIVE_NOTES: usize = 64;

/// Active synthesizer backend owned by the render engine.
#[allow(clippy::large_enum_variant)]
pub enum SynthBackend {
    Fallback(FallbackSynth),
    SoundFont(Box<Synthesizer>),
}

impl SynthBackend {
    fn note_on(&mut self, channel: u8, category: Category, pitch: u8, velocity: u8, gain: f32) {
        if velocity == 0 || !gain.is_finite() || gain <= 0.001 {
            return;
        }
        match self {
            SynthBackend::Fallback(synth) => synth.note_on(category, pitch, velocity, gain),
            SynthBackend::SoundFont(synth) => {
                let scaled_vel = (f32::from(velocity) * gain.clamp(0.0, 1.0))
                    .round()
                    .clamp(1.0, 127.0) as i32;
                synth.process_midi_message(i32::from(channel), 0x90, i32::from(pitch), scaled_vel);
            }
        }
    }

    fn note_off(&mut self, channel: u8, category: Category, pitch: u8) {
        match self {
            SynthBackend::Fallback(synth) => synth.note_off(category, pitch),
            SynthBackend::SoundFont(synth) => {
                synth.process_midi_message(i32::from(channel), 0x80, i32::from(pitch), 0);
            }
        }
    }

    fn all_notes_off(&mut self, immediate: bool) {
        match self {
            SynthBackend::Fallback(synth) => synth.all_notes_off(immediate),
            SynthBackend::SoundFont(synth) => synth.note_off_all(immediate),
        }
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        match self {
            SynthBackend::Fallback(synth) => synth.render(left, right),
            SynthBackend::SoundFont(synth) => {
                synth.render(left, right);
                // Keep output safely bounded with gentle soft limiting.
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    *l = (*l).tanh();
                    *r = (*r).tanh();
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveNote {
    active: bool,
    off_beat: f64,
    channel: u8,
    category: Category,
    pitch: u8,
}

impl ActiveNote {
    const fn inactive() -> Self {
        Self {
            active: false,
            off_beat: 0.0,
            channel: 0,
            category: Category::Drums,
            pitch: 0,
        }
    }
}

/// Sends GM Bank Select and Program Change messages so a newly loaded SF2
/// immediately plays sensible instruments on all beat-maker channels.
pub fn configure_gm_soundfont(synth: &mut Synthesizer) {
    for category in [Category::Bass, Category::Chords, Category::Lead] {
        let ch = i32::from(category_channel(category));
        let program = i32::from(default_gm_program(category));
        // Bank MSB = 0 (GM melodic bank)
        synth.process_midi_message(ch, 0xB0, 0x00, 0);
        // Program Change
        synth.process_midi_message(ch, 0xC0, program, 0);
    }
    // Channel 9: GM Drum kit bank 128, program 0
    let drum_ch = i32::from(category_channel(Category::Drums));
    synth.process_midi_message(drum_ch, 0xB0, 0x00, 128);
    synth.process_midi_message(drum_ch, 0xC0, 0, 0);
}

/// Loads a SoundFont (`.sf2`) file off the audio thread and initializes a GM synthesizer.
pub fn load_soundfont_synth(path: &Path, sample_rate: u32) -> Result<Box<Synthesizer>, AudioError> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidSampleRate(sample_rate));
    }
    let mut file = File::open(path)?;
    let soundfont =
        Arc::new(SoundFont::new(&mut file).map_err(|e| AudioError::SoundFont(format!("{e:?}")))?);
    let settings = SynthesizerSettings::new(sample_rate as i32);
    let mut synth = Synthesizer::new(&soundfont, &settings)
        .map_err(|e| AudioError::SoundFont(e.to_string()))?;
    configure_gm_soundfont(&mut synth);
    Ok(Box::new(synth))
}

/// Sample-accurate, real-time-safe audio sequencer and renderer.
///
/// All scratch memory is pre-allocated in `new()`. After construction,
/// `render_block`, `replace_snapshot`, and `replace_synth` perform zero heap
/// allocations and zero drops.
pub struct RenderEngine {
    sample_rate: u32,
    snapshot: Box<AudioSnapshot>,
    synth: SynthBackend,
    is_playing: bool,
    playhead_beats: f64,
    active_notes: [ActiveNote; MAX_ACTIVE_NOTES],
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
}

impl RenderEngine {
    pub fn new(sample_rate: u32, mut snapshot: AudioSnapshot, synth: SynthBackend) -> Self {
        snapshot.bpm = snapshot.bpm.clamp(MIN_BPM, MAX_BPM);
        Self {
            sample_rate: sample_rate.max(8_000),
            snapshot: Box::new(snapshot),
            synth,
            is_playing: false,
            playhead_beats: 0.0,
            active_notes: [ActiveNote::inactive(); MAX_ACTIVE_NOTES],
            scratch_left: vec![0.0_f32; SCRATCH_FRAMES],
            scratch_right: vec![0.0_f32; SCRATCH_FRAMES],
        }
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    pub fn playhead_beats(&self) -> f64 {
        self.playhead_beats
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.is_playing == playing {
            return;
        }
        self.is_playing = playing;
        if !playing {
            self.release_all_tracked_notes();
        }
    }

    pub fn stop(&mut self) {
        self.is_playing = false;
        self.playhead_beats = 0.0;
        self.clear_tracked_notes();
        self.synth.all_notes_off(true);
    }

    pub fn seek_beat(&mut self, beat: f64) {
        if !beat.is_finite() {
            return;
        }
        let max_beat = self.snapshot.total_beats();
        self.playhead_beats = beat.clamp(0.0, max_beat);
        self.release_all_tracked_notes();
    }

    pub fn set_bpm(&mut self, bpm: u16) {
        self.snapshot.bpm = bpm.clamp(MIN_BPM, MAX_BPM);
    }

    /// Swaps in a new snapshot without allocating or dropping the previous one.
    pub fn replace_snapshot(&mut self, mut new_snapshot: Box<AudioSnapshot>) -> Box<AudioSnapshot> {
        new_snapshot.bpm = new_snapshot.bpm.clamp(MIN_BPM, MAX_BPM);
        let old = std::mem::replace(&mut self.snapshot, new_snapshot);
        let max_beat = self.snapshot.total_beats();
        if self.playhead_beats > max_beat {
            self.playhead_beats = max_beat;
        }
        old
    }

    /// Swaps in a new synth backend without allocating or dropping the previous one.
    pub fn replace_synth(&mut self, new_synth: SynthBackend) -> SynthBackend {
        self.clear_tracked_notes();
        std::mem::replace(&mut self.synth, new_synth)
    }

    /// Renders stereo audio into `left` and `right` with sample-accurate note events.
    pub fn render_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let total_frames = left.len().min(right.len());
        let mut frame_offset = 0;

        while frame_offset < total_frames {
            let chunk = (total_frames - frame_offset).min(SCRATCH_FRAMES);
            self.render_chunk(chunk);
            left[frame_offset..frame_offset + chunk].copy_from_slice(&self.scratch_left[..chunk]);
            right[frame_offset..frame_offset + chunk].copy_from_slice(&self.scratch_right[..chunk]);
            frame_offset += chunk;
        }
    }

    fn render_chunk(&mut self, chunk_frames: usize) {
        if !self.is_playing || self.snapshot.total_beats() <= 0.0 {
            self.synth.render(
                &mut self.scratch_left[..chunk_frames],
                &mut self.scratch_right[..chunk_frames],
            );
            return;
        }

        let total_beats = self.snapshot.total_beats();
        let beats_per_sample = (f64::from(self.snapshot.bpm) / 60.0) / f64::from(self.sample_rate);
        let mut pos = 0;

        while pos < chunk_frames {
            if !self.is_playing {
                let rem = chunk_frames - pos;
                self.synth.render(
                    &mut self.scratch_left[pos..pos + rem],
                    &mut self.scratch_right[pos..pos + rem],
                );
                break;
            }

            if self.playhead_beats >= total_beats {
                if self.snapshot.loop_enabled {
                    self.release_all_tracked_notes();
                    self.playhead_beats = 0.0;
                } else {
                    self.playhead_beats = total_beats;
                    self.is_playing = false;
                    self.release_all_tracked_notes();
                    continue;
                }
            }

            let cur_beat = self.playhead_beats;
            let remaining_frames = chunk_frames - pos;
            let max_end_beat = cur_beat + remaining_frames as f64 * beats_per_sample;

            // Fire any notes and note-offs due right at `cur_beat` (including beat 0.0).
            self.fire_events_at_or_before(cur_beat);

            // Find the earliest upcoming event strictly after `cur_beat` within this chunk.
            let mut next_event_beat = max_end_beat.min(total_beats);

            for active in &self.active_notes {
                if active.active && active.off_beat > cur_beat && active.off_beat < next_event_beat
                {
                    next_event_beat = active.off_beat;
                }
            }

            let start_idx = self.first_note_index_after(cur_beat);
            if let Some(note) = self.snapshot.notes.get(start_idx)
                && note.beat_pos > cur_beat
                && note.beat_pos < next_event_beat
            {
                next_event_beat = note.beat_pos;
            }

            let delta_beats = (next_event_beat - cur_beat).max(0.0);
            let mut seg_frames = if beats_per_sample > 0.0 {
                (delta_beats / beats_per_sample).ceil() as usize
            } else {
                remaining_frames
            };
            seg_frames = seg_frames.clamp(1, remaining_frames);

            self.synth.render(
                &mut self.scratch_left[pos..pos + seg_frames],
                &mut self.scratch_right[pos..pos + seg_frames],
            );

            let prev_beat = cur_beat;
            let raw_next_beat = prev_beat + seg_frames as f64 * beats_per_sample;
            pos += seg_frames;

            if raw_next_beat >= total_beats {
                // Fire any notes strictly in (prev_beat, total_beats) before end/loop wrap.
                self.fire_events_in_range(prev_beat, total_beats);
                if self.snapshot.loop_enabled {
                    self.release_all_tracked_notes();
                    self.playhead_beats = 0.0;
                } else {
                    self.playhead_beats = total_beats;
                    self.is_playing = false;
                    self.release_all_tracked_notes();
                }
            } else {
                self.fire_events_in_range(prev_beat, raw_next_beat);
                self.playhead_beats = raw_next_beat;
            }
        }
    }

    fn first_note_index_at_or_after(&self, beat: f64) -> usize {
        self.snapshot
            .notes
            .partition_point(|n| n.beat_pos < beat - 1e-12)
    }

    fn first_note_index_after(&self, beat: f64) -> usize {
        self.snapshot
            .notes
            .partition_point(|n| n.beat_pos <= beat + 1e-12)
    }

    fn fire_events_at_or_before(&mut self, beat: f64) {
        let eps = 1e-12;
        for i in 0..MAX_ACTIVE_NOTES {
            if self.active_notes[i].active && self.active_notes[i].off_beat <= beat + eps {
                let n = self.active_notes[i];
                self.active_notes[i].active = false;
                self.synth.note_off(n.channel, n.category, n.pitch);
            }
        }

        let start = self.first_note_index_at_or_after(beat);
        let len = self.snapshot.notes.len();
        let mut idx = start;
        while idx < len {
            let note = self.snapshot.notes[idx];
            if note.beat_pos > beat + eps {
                break;
            }
            self.trigger_note(
                note.channel,
                note.category,
                note.pitch,
                note.velocity,
                note.gain,
                note.beat_pos + note.duration_beats,
            );
            idx += 1;
        }
    }

    fn fire_events_in_range(&mut self, prev_beat: f64, next_beat: f64) {
        let eps = 1e-12;
        for i in 0..MAX_ACTIVE_NOTES {
            if self.active_notes[i].active
                && self.active_notes[i].off_beat > prev_beat + eps
                && self.active_notes[i].off_beat <= next_beat + eps
            {
                let n = self.active_notes[i];
                self.active_notes[i].active = false;
                self.synth.note_off(n.channel, n.category, n.pitch);
            }
        }

        let start = self.first_note_index_after(prev_beat);
        let len = self.snapshot.notes.len();
        let mut idx = start;
        while idx < len {
            let note = self.snapshot.notes[idx];
            if note.beat_pos >= next_beat - eps {
                break;
            }
            self.trigger_note(
                note.channel,
                note.category,
                note.pitch,
                note.velocity,
                note.gain,
                note.beat_pos + note.duration_beats,
            );
            idx += 1;
        }
    }

    fn trigger_note(
        &mut self,
        channel: u8,
        category: Category,
        pitch: u8,
        velocity: u8,
        gain: f32,
        off_beat: f64,
    ) {
        if velocity == 0 || !gain.is_finite() || gain <= 0.001 {
            return;
        }
        self.synth.note_on(channel, category, pitch, velocity, gain);
        if category == Category::Drums {
            return;
        }

        // Reuse an existing slot for the same channel+pitch if active, or an empty slot.
        let mut empty_slot = None;
        let mut earliest_slot = 0;
        let mut earliest_off = f64::INFINITY;
        for (i, slot) in self.active_notes.iter_mut().enumerate() {
            if slot.active && slot.channel == channel && slot.pitch == pitch {
                slot.off_beat = off_beat;
                return;
            }
            if !slot.active && empty_slot.is_none() {
                empty_slot = Some(i);
            }
            if slot.active && slot.off_beat < earliest_off {
                earliest_off = slot.off_beat;
                earliest_slot = i;
            }
        }

        let target = empty_slot.unwrap_or(earliest_slot);
        let evicted = self.active_notes[target];
        if evicted.active {
            self.synth
                .note_off(evicted.channel, evicted.category, evicted.pitch);
        }
        self.active_notes[target] = ActiveNote {
            active: true,
            off_beat,
            channel,
            category,
            pitch,
        };
    }

    fn release_all_tracked_notes(&mut self) {
        for slot in &mut self.active_notes {
            if slot.active {
                let n = *slot;
                slot.active = false;
                self.synth.note_off(n.channel, n.category, n.pitch);
            }
        }
    }

    fn clear_tracked_notes(&mut self) {
        for slot in &mut self.active_notes {
            slot.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_engine_handles_zero_bpm_and_evicts_65th_note_with_note_off() {
        let sample_rate = 22_050;
        let snapshot = AudioSnapshot {
            bpm: 0,
            total_bars: 4,
            loop_enabled: false,
            notes: Vec::new(),
        };
        let mut engine = RenderEngine::new(
            sample_rate,
            snapshot,
            SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
        );
        assert_eq!(engine.snapshot.bpm, MIN_BPM);

        // Also ensure replace_snapshot clamps bpm.
        engine.replace_snapshot(Box::new(AudioSnapshot {
            bpm: 999,
            total_bars: 4,
            loop_enabled: false,
            notes: Vec::new(),
        }));
        assert_eq!(engine.snapshot.bpm, MAX_BPM);

        // Render with zero-bpm-constructed snapshot should advance smoothly without NaN or panic.
        let mut left = vec![0.0_f32; 512];
        let mut right = vec![0.0_f32; 512];
        engine.set_playing(true);
        engine.render_block(&mut left, &mut right);
        assert!(engine.playhead_beats().is_finite());
        assert!(engine.playhead_beats() > 0.0);

        // Trigger 65 distinct melodic notes. Place the earliest off_beat in the second
        // half (slot 40, pitch 60) so it stays alive in FallbackSynth's 32-voice pool
        // when the 65th note is added and RenderEngine evicts it.
        let mut evict_engine = RenderEngine::new(
            sample_rate,
            AudioSnapshot {
                bpm: 120,
                total_bars: 4,
                loop_enabled: false,
                notes: Vec::new(),
            },
            SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
        );

        for i in 0..MAX_ACTIVE_NOTES {
            let off_beat = if i == 40 { 1.0 } else { 10.0 + i as f64 };
            evict_engine.trigger_note(2, Category::Lead, 20 + i as u8, 100, 0.8, off_beat);
        }
        // Trigger 65th note -> evicts pitch 60 (slot 40) and calls note_off on it.
        evict_engine.trigger_note(2, Category::Lead, 100, 100, 0.8, 20.0);
        assert_eq!(evict_engine.active_notes[40].pitch, 100);
        assert!(evict_engine.active_notes[40].active);

        if let SynthBackend::Fallback(fb) = &evict_engine.synth {
            assert!(
                fb.voices_for_test()
                    .iter()
                    .any(|(pitch, active, releasing)| *pitch == 60 && *active && *releasing),
                "evicted pitch 60 must have received note_off"
            );
        } else {
            panic!("expected fallback synth");
        }
    }
}
