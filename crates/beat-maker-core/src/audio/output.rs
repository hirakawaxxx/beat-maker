use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use rustysynth::Synthesizer;

use crate::audio::fallback_synth::FallbackSynth;
use crate::audio::renderer::{RenderEngine, SynthBackend, load_soundfont_synth};
use crate::audio::snapshot::AudioSnapshot;
use crate::audio::{AudioError, float_to_i16};
use crate::model::{LoopPattern, ProjectState};

const CMD_QUEUE_CAPACITY: usize = 128;
const GARBAGE_QUEUE_CAPACITY: usize = 128;
const CALLBACK_BUFFER_FRAMES: usize = 4096;

/// Lock-free playhead and transport state shared between the audio callback and UI.
#[derive(Debug)]
pub struct TransportClock {
    playhead_beat_bits: AtomicU64,
    is_playing: AtomicBool,
}

impl TransportClock {
    pub fn new(initial_beat: f64, initial_playing: bool) -> Self {
        Self {
            playhead_beat_bits: AtomicU64::new(initial_beat.to_bits()),
            is_playing: AtomicBool::new(initial_playing),
        }
    }

    pub fn playhead_beats(&self) -> f32 {
        f64::from_bits(self.playhead_beat_bits.load(Ordering::Relaxed)) as f32
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing.load(Ordering::Relaxed)
    }

    fn store(&self, beat: f64, playing: bool) {
        self.playhead_beat_bits
            .store(beat.to_bits(), Ordering::Relaxed);
        self.is_playing.store(playing, Ordering::Relaxed);
    }
}

enum EngineCommand {
    SetPlaying(bool),
    Stop,
    SeekBeat(f64),
    SetBpm(u16),
    LoadSnapshot(Box<AudioSnapshot>),
    UseSoundFont(Box<Synthesizer>),
    UseFallback,
}

#[allow(dead_code)]
enum GarbageItem {
    Snapshot(Box<AudioSnapshot>),
    Synth(Box<Synthesizer>),
}

/// Real-time audio output engine backed by `cpal` and lock-free `rtrb` ring buffers.
pub struct AudioEngine {
    _stream: Stream,
    sample_rate: u32,
    clock: Arc<TransportClock>,
    cmd_tx: Producer<EngineCommand>,
    garbage_rx: Consumer<GarbageItem>,
}

impl AudioEngine {
    pub fn start(initial_project: &ProjectState) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Device("no default output audio device".to_string()))?;

        let supported_config = device
            .default_output_config()
            .map_err(|e| AudioError::Device(e.to_string()))?;

        let sample_format = supported_config.sample_format();
        let config: StreamConfig = supported_config.into();
        let sample_rate = config.sample_rate;
        let channels = usize::from(config.channels).max(1);

        let clock = Arc::new(TransportClock::new(
            f64::from(initial_project.playhead_beats),
            initial_project.is_playing,
        ));

        let (cmd_tx, mut cmd_rx) = RingBuffer::<EngineCommand>::new(CMD_QUEUE_CAPACITY);
        let (mut garbage_tx, garbage_rx) = RingBuffer::<GarbageItem>::new(GARBAGE_QUEUE_CAPACITY);

        let initial_snapshot = AudioSnapshot::from_project(initial_project);
        let mut engine = RenderEngine::new(
            sample_rate,
            initial_snapshot,
            SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
        );
        engine.seek_beat(f64::from(initial_project.playhead_beats));
        engine.set_playing(initial_project.is_playing);

        let mut left_buf = vec![0.0_f32; CALLBACK_BUFFER_FRAMES];
        let mut right_buf = vec![0.0_f32; CALLBACK_BUFFER_FRAMES];
        let cb_clock = Arc::clone(&clock);

        let err_fn = |err| {
            eprintln!("beat-maker audio stream error: {err}");
        };

        let mut drain_and_render =
            move |frames: usize, write_frame: &mut dyn FnMut(usize, f32, f32)| {
                // Drain pending commands without blocking, allocating, or dropping retired items.
                // Stop draining if the garbage queue is full so replaced Box values cannot drop on the RT thread.
                while !garbage_tx.is_full() {
                    let Ok(cmd) = cmd_rx.pop() else {
                        break;
                    };
                    match cmd {
                        EngineCommand::SetPlaying(playing) => engine.set_playing(playing),
                        EngineCommand::Stop => engine.stop(),
                        EngineCommand::SeekBeat(beat) => engine.seek_beat(beat),
                        EngineCommand::SetBpm(bpm) => engine.set_bpm(bpm),
                        EngineCommand::LoadSnapshot(snapshot) => {
                            let old = engine.replace_snapshot(snapshot);
                            let _ = garbage_tx.push(GarbageItem::Snapshot(old));
                        }
                        EngineCommand::UseSoundFont(synth) => {
                            let old = engine.replace_synth(SynthBackend::SoundFont(synth));
                            if let SynthBackend::SoundFont(old_sf) = old {
                                let _ = garbage_tx.push(GarbageItem::Synth(old_sf));
                            }
                        }
                        EngineCommand::UseFallback => {
                            let old = engine.replace_synth(SynthBackend::Fallback(
                                FallbackSynth::new(sample_rate),
                            ));
                            if let SynthBackend::SoundFont(old_sf) = old {
                                let _ = garbage_tx.push(GarbageItem::Synth(old_sf));
                            }
                        }
                    }
                }

                let mut offset = 0;
                while offset < frames {
                    let chunk = (frames - offset).min(CALLBACK_BUFFER_FRAMES);
                    engine.render_block(&mut left_buf[..chunk], &mut right_buf[..chunk]);
                    for i in 0..chunk {
                        write_frame(offset + i, left_buf[i], right_buf[i]);
                    }
                    offset += chunk;
                }

                cb_clock.store(engine.playhead_beats(), engine.is_playing());
            };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    let frames = data.len() / channels;
                    let mut write_frame = |frame_idx: usize, l: f32, r: f32| {
                        let base = frame_idx * channels;
                        if channels == 1 {
                            data[base] = (l + r) * 0.5;
                        } else {
                            data[base] = l;
                            data[base + 1] = r;
                            for ch in 2..channels {
                                data[base + ch] = 0.0;
                            }
                        }
                    };
                    drain_and_render(frames, &mut write_frame);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    let frames = data.len() / channels;
                    let mut write_frame = |frame_idx: usize, l: f32, r: f32| {
                        let base = frame_idx * channels;
                        let li = float_to_i16(l);
                        let ri = float_to_i16(r);
                        if channels == 1 {
                            data[base] = float_to_i16((l + r) * 0.5);
                        } else {
                            data[base] = li;
                            data[base + 1] = ri;
                            for ch in 2..channels {
                                data[base + ch] = 0;
                            }
                        }
                    };
                    drain_and_render(frames, &mut write_frame);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    let frames = data.len() / channels;
                    let mut write_frame = |frame_idx: usize, l: f32, r: f32| {
                        let base = frame_idx * channels;
                        let lu = float_to_u16(l);
                        let ru = float_to_u16(r);
                        if channels == 1 {
                            data[base] = float_to_u16((l + r) * 0.5);
                        } else {
                            data[base] = lu;
                            data[base + 1] = ru;
                            for ch in 2..channels {
                                data[base + ch] = u16::MAX / 2;
                            }
                        }
                    };
                    drain_and_render(frames, &mut write_frame);
                },
                err_fn,
                None,
            ),
            other => {
                return Err(AudioError::Device(format!(
                    "unsupported output sample format: {other:?}"
                )));
            }
        }
        .map_err(|e| AudioError::Device(e.to_string()))?;

        stream
            .play()
            .map_err(|e| AudioError::Device(e.to_string()))?;

        Ok(Self {
            _stream: stream,
            sample_rate,
            clock,
            cmd_tx,
            garbage_rx,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn clock(&self) -> Arc<TransportClock> {
        Arc::clone(&self.clock)
    }

    pub fn sync_project(&mut self, project: &ProjectState) {
        self.collect_garbage();
        let snapshot = Box::new(AudioSnapshot::from_project(project));
        let _ = self.cmd_tx.push(EngineCommand::LoadSnapshot(snapshot));
    }

    pub fn start_pattern_preview(&mut self, pattern: &LoopPattern, bpm: u16) {
        self.collect_garbage();
        let snapshot = Box::new(AudioSnapshot::from_pattern_preview(pattern, bpm));
        let _ = self.cmd_tx.push(EngineCommand::LoadSnapshot(snapshot));
        let _ = self.cmd_tx.push(EngineCommand::SeekBeat(0.0));
        let _ = self.cmd_tx.push(EngineCommand::SetPlaying(true));
    }

    pub fn sync_pattern_preview(&mut self, pattern: &LoopPattern, bpm: u16) {
        self.collect_garbage();
        let snapshot = Box::new(AudioSnapshot::from_pattern_preview(pattern, bpm));
        let _ = self.cmd_tx.push(EngineCommand::LoadSnapshot(snapshot));
    }

    pub fn set_playing(&mut self, playing: bool) {
        let _ = self.cmd_tx.push(EngineCommand::SetPlaying(playing));
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.push(EngineCommand::Stop);
    }

    pub fn seek_beat(&mut self, beat: f32) {
        let _ = self.cmd_tx.push(EngineCommand::SeekBeat(f64::from(beat)));
    }

    pub fn set_bpm(&mut self, bpm: u16) {
        let _ = self.cmd_tx.push(EngineCommand::SetBpm(bpm));
    }

    /// Swaps a pre-loaded SoundFont synthesizer onto the audio thread without doing file I/O.
    pub fn install_soundfont_synth(&mut self, synth: Box<Synthesizer>) -> Result<(), AudioError> {
        self.collect_garbage();
        self.cmd_tx
            .push(EngineCommand::UseSoundFont(synth))
            .map_err(|_| AudioError::Device("audio command queue full".to_string()))?;
        Ok(())
    }

    /// Loads a `.sf2` file on the calling thread and swaps it onto the audio thread.
    pub fn load_soundfont_file(&mut self, path: &Path) -> Result<(), AudioError> {
        let synth = load_soundfont_synth(path, self.sample_rate)?;
        self.install_soundfont_synth(synth)
    }

    pub fn use_fallback_synth(&mut self) {
        self.collect_garbage();
        let _ = self.cmd_tx.push(EngineCommand::UseFallback);
    }

    /// Drops boxed snapshots/synthesizers retired from the audio thread.
    pub fn collect_garbage(&mut self) {
        while let Ok(item) = self.garbage_rx.pop() {
            drop(item);
        }
    }
}

#[inline]
fn float_to_u16(sample: f32) -> u16 {
    ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * f32::from(u16::MAX)) as u16
}
