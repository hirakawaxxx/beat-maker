use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::audio::fallback_synth::FallbackSynth;
use crate::audio::renderer::{RenderEngine, SynthBackend, load_soundfont_synth};
use crate::audio::snapshot::AudioSnapshot;
use crate::audio::{AudioError, float_to_i16};
use crate::model::{MAX_BPM, MIN_BPM, ProjectState};

const EXPORT_CHUNK_FRAMES: usize = 1024;
const TAIL_SECONDS: f64 = 0.5;
const MIN_SAMPLE_RATE: u32 = 8_000;

static EXPORT_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Metadata about a completed offline WAV export.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReport {
    pub path: PathBuf,
    pub frames: u64,
    pub sample_rate: u32,
    pub duration_seconds: f64,
}

/// Renders the full project timeline plus a short release tail to a 16-bit PCM stereo WAV file,
/// writing atomically via a sibling temporary file and rename.
pub fn export_wav(
    project: &ProjectState,
    path: &Path,
    sample_rate: u32,
    soundfont_path: Option<&Path>,
) -> Result<ExportReport, AudioError> {
    if sample_rate < MIN_SAMPLE_RATE {
        return Err(AudioError::InvalidSampleRate(sample_rate));
    }

    let synth = match soundfont_path {
        Some(sf_path) => SynthBackend::SoundFont(load_soundfont_synth(sf_path, sample_rate)?),
        None => SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
    };

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p)?;
            p
        }
        _ => Path::new("."),
    };

    let mut snapshot = AudioSnapshot::from_project(project);
    snapshot.bpm = snapshot.bpm.clamp(MIN_BPM, MAX_BPM);
    snapshot.loop_enabled = false;
    let total_beats = snapshot.total_beats();
    let bpm = f64::from(snapshot.bpm);
    let body_seconds = total_beats * (60.0 / bpm);
    let total_seconds = body_seconds + TAIL_SECONDS;
    let total_frames = (total_seconds * f64::from(sample_rate)).ceil() as u64;

    let mut engine = RenderEngine::new(sample_rate, snapshot, synth);
    engine.seek_beat(0.0);
    engine.set_playing(true);

    let spec = WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };

    let tmp_path = unique_temp_wav_path(parent);
    let write_result = (|| -> Result<u64, AudioError> {
        let mut writer =
            WavWriter::create(&tmp_path, spec).map_err(|e| AudioError::Wav(e.to_string()))?;

        let mut left = vec![0.0_f32; EXPORT_CHUNK_FRAMES];
        let mut right = vec![0.0_f32; EXPORT_CHUNK_FRAMES];
        let mut written: u64 = 0;

        while written < total_frames {
            let chunk = ((total_frames - written) as usize).min(EXPORT_CHUNK_FRAMES);
            engine.render_block(&mut left[..chunk], &mut right[..chunk]);

            for i in 0..chunk {
                writer
                    .write_sample(float_to_i16(left[i]))
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
                writer
                    .write_sample(float_to_i16(right[i]))
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
            }
            written += chunk as u64;
        }

        writer
            .finalize()
            .map_err(|e| AudioError::Wav(e.to_string()))?;
        Ok(written)
    })();

    let written = match write_result {
        Ok(frames) => frames,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AudioError::Io(err));
    }

    Ok(ExportReport {
        path: path.to_path_buf(),
        frames: written,
        sample_rate,
        duration_seconds: written as f64 / f64::from(sample_rate),
    })
}

fn unique_temp_wav_path(dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = EXPORT_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".beat-maker-export-{pid}-{seq}.wav"))
}
