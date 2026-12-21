use std::fs;
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::audio::AudioError;
use crate::audio::fallback_synth::FallbackSynth;
use crate::audio::renderer::{RenderEngine, SynthBackend, load_soundfont_synth};
use crate::audio::snapshot::AudioSnapshot;
use crate::model::ProjectState;

const EXPORT_CHUNK_FRAMES: usize = 1024;
const TAIL_SECONDS: f64 = 0.5;

/// Metadata about a completed offline WAV export.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReport {
    pub path: PathBuf,
    pub frames: u64,
    pub sample_rate: u32,
    pub duration_seconds: f64,
}

/// Renders the full project timeline plus a short release tail to a 16-bit PCM stereo WAV file.
pub fn export_wav(
    project: &ProjectState,
    path: &Path,
    sample_rate: u32,
    soundfont_path: Option<&Path>,
) -> Result<ExportReport, AudioError> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidSampleRate(sample_rate));
    }

    let synth = match soundfont_path {
        Some(sf_path) => SynthBackend::SoundFont(load_soundfont_synth(sf_path, sample_rate)?),
        None => SynthBackend::Fallback(FallbackSynth::new(sample_rate)),
    };

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut snapshot = AudioSnapshot::from_project(project);
    snapshot.loop_enabled = false;
    let total_beats = snapshot.total_beats();
    let bpm = f64::from(snapshot.bpm.max(1));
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
    let mut writer = WavWriter::create(path, spec).map_err(|e| AudioError::Wav(e.to_string()))?;

    let mut left = vec![0.0_f32; EXPORT_CHUNK_FRAMES];
    let mut right = vec![0.0_f32; EXPORT_CHUNK_FRAMES];
    let mut written: u64 = 0;

    while written < total_frames {
        let chunk = ((total_frames - written) as usize).min(EXPORT_CHUNK_FRAMES);
        engine.render_block(&mut left[..chunk], &mut right[..chunk]);

        for i in 0..chunk {
            let l = (left[i].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            let r = (right[i].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            writer
                .write_sample(l)
                .map_err(|e| AudioError::Wav(e.to_string()))?;
            writer
                .write_sample(r)
                .map_err(|e| AudioError::Wav(e.to_string()))?;
        }
        written += chunk as u64;
    }

    writer
        .finalize()
        .map_err(|e| AudioError::Wav(e.to_string()))?;

    Ok(ExportReport {
        path: path.to_path_buf(),
        frames: written,
        sample_rate,
        duration_seconds: written as f64 / f64::from(sample_rate),
    })
}

/// Serializes the full `ProjectState` as pretty-printed JSON.
pub fn export_project_json(project: &ProjectState, path: &Path) -> Result<(), AudioError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let json =
        serde_json::to_string_pretty(project).map_err(|e| AudioError::Json(e.to_string()))?;
    fs::write(path, json)?;
    Ok(())
}
