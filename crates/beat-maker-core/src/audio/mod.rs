pub mod export;
pub mod fallback_synth;
#[cfg(feature = "audio-output")]
pub mod output;
pub mod renderer;
pub mod snapshot;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub const BUILTIN_SYNTH_NAME: &str = "Built-in Synth";

pub use export::{ExportReport, export_wav};
pub use fallback_synth::FallbackSynth;
#[cfg(feature = "audio-output")]
pub use output::{AudioEngine, TransportClock};
pub use renderer::{RenderEngine, SynthBackend, configure_gm_soundfont, load_soundfont_synth};
pub use rustysynth::Synthesizer;
pub use snapshot::{
    AudioSnapshot, ScheduledNote, category_channel, default_gm_program, default_note_duration_beats,
};

#[derive(Debug)]
pub enum AudioError {
    Io(std::io::Error),
    SoundFont(String),
    Wav(String),
    Device(String),
    InvalidSampleRate(u32),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Io(err) => write!(f, "audio I/O error: {err}"),
            AudioError::SoundFont(msg) => write!(f, "soundfont error: {msg}"),
            AudioError::Wav(msg) => write!(f, "WAV export error: {msg}"),
            AudioError::Device(msg) => write!(f, "audio device error: {msg}"),
            AudioError::InvalidSampleRate(sr) => write!(f, "invalid sample rate: {sr}"),
        }
    }
}

impl std::error::Error for AudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AudioError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AudioError {
    fn from(err: std::io::Error) -> Self {
        AudioError::Io(err)
    }
}

#[inline]
pub(crate) fn float_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
}

/// Scans `dir` for `.sf2` files (case-insensitive) and returns them sorted by filename.
pub fn discover_soundfonts(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sf2"))
        })
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files
}
