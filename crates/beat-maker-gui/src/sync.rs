use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use beat_maker_core::{
    BUILTIN_SYNTH_NAME, PersistenceError, ProjectState, Synthesizer, load_project_json,
    validate_soundfont_name,
};
use iced::futures::{SinkExt, StreamExt, channel::mpsc};
use notify::{EventKind, RecursiveMode, Watcher};

pub const SOUNDFONTS_DIR: &str = "soundfonts";
pub const EXPORTS_DIR: &str = "exports";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Wrapper enabling a pre-loaded `Synthesizer` to travel through `Clone + Debug` iced messages.
#[derive(Clone)]
pub struct PendingSynth(Arc<Mutex<Option<Box<Synthesizer>>>>);

impl PendingSynth {
    pub fn new(synth: Box<Synthesizer>) -> Self {
        Self(Arc::new(Mutex::new(Some(synth))))
    }

    pub fn take(&self) -> Option<Box<Synthesizer>> {
        self.0.lock().ok().and_then(|mut guard| guard.take())
    }
}

impl fmt::Debug for PendingSynth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingSynth(..)")
    }
}

#[derive(Debug, Clone)]
pub enum WatchEvent {
    Changed,
    Error(String),
}

#[derive(Debug)]
pub struct BootProject {
    pub project_path: Option<PathBuf>,
    pub project: ProjectState,
    pub last_saved_json: Option<Vec<u8>>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub enum PersistError {
    Conflict,
    Failed(String),
}

pub fn parse_project_arg() -> Result<Option<PathBuf>, String> {
    parse_project_arg_from(std::env::args().skip(1))
}

pub fn parse_project_arg_from<I, S>(args: I) -> Result<Option<PathBuf>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let mut project_path = None;

    while let Some(arg) = iter.next() {
        let arg_str = arg.as_ref();
        if arg_str == "--project" {
            let value = iter
                .next()
                .ok_or_else(|| "missing path after --project".to_string())?;
            let value_str = value.as_ref();
            if value_str.is_empty() {
                return Err("missing path after --project".to_string());
            }
            project_path = Some(PathBuf::from(value_str));
        } else if let Some(value) = arg_str.strip_prefix("--project=") {
            if value.is_empty() {
                return Err("missing path in --project=<path>".to_string());
            }
            project_path = Some(PathBuf::from(value));
        }
    }

    Ok(project_path)
}

pub fn normalize_project_path(raw: PathBuf) -> PathBuf {
    let abs = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&raw))
            .unwrap_or(raw)
    };
    if let (Some(parent), Some(file_name)) = (abs.parent(), abs.file_name())
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        return canon_parent.join(file_name);
    }
    abs
}

/// Validates a SoundFont name using core rules and resolves it inside `soundfonts/`.
/// Returns `Ok(None)` for `BUILTIN_SYNTH_NAME`.
pub fn resolve_soundfont_path(name: &str) -> Result<Option<PathBuf>, String> {
    let valid = validate_soundfont_name(name).map_err(|e| e.to_string())?;
    if valid == BUILTIN_SYNTH_NAME {
        return Ok(None);
    }
    let is_sf2 = Path::new(valid)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sf2"));
    if !is_sf2 {
        return Err(format!(
            "invalid soundfont file '{valid}': expected .sf2 extension"
        ));
    }
    Ok(Some(PathBuf::from(SOUNDFONTS_DIR).join(valid)))
}

fn write_bytes_atomic(bytes: &[u8], path: &Path) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p).map_err(|e| format!("project I/O error: {e}"))?;
            p
        }
        _ => Path::new("."),
    };

    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".beat-maker-tmp-{pid}-{seq}.json"));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("project I/O error: {err}"));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("project I/O error: {err}"));
    }

    Ok(())
}

pub fn load_boot_project(arg_result: Result<Option<PathBuf>, String>) -> BootProject {
    let raw_path = match arg_result {
        Ok(Some(path)) => path,
        Ok(None) => {
            return BootProject {
                project_path: None,
                project: ProjectState::demo_preset(),
                last_saved_json: None,
                error: None,
            };
        }
        Err(err) => {
            return BootProject {
                project_path: None,
                project: ProjectState::demo_preset(),
                last_saved_json: None,
                error: Some(err),
            };
        }
    };

    let path = normalize_project_path(raw_path);
    match load_project_json(&path) {
        Ok(loaded) => BootProject {
            last_saved_json: fs::read(&path).ok(),
            project_path: Some(path),
            project: loaded,
            error: None,
        },
        Err(PersistenceError::Io(err)) if err.kind() == ErrorKind::NotFound => {
            let demo = ProjectState::demo_preset();
            let mut last_saved_json = None;
            let mut error = None;
            match serde_json::to_string_pretty(&demo) {
                Ok(json) => {
                    let bytes = json.into_bytes();
                    match write_bytes_atomic(&bytes, &path) {
                        Ok(()) => last_saved_json = Some(bytes),
                        Err(save_err) => error = Some(save_err),
                    }
                }
                Err(ser_err) => error = Some(format!("project JSON error: {ser_err}")),
            }
            BootProject {
                project_path: Some(path),
                project: demo,
                last_saved_json,
                error,
            }
        }
        Err(err) => BootProject {
            // Never bind to a corrupt or unreadable file so subsequent edits cannot overwrite it.
            project_path: None,
            project: ProjectState::demo_preset(),
            last_saved_json: None,
            error: Some(format!("{err} (opened demo without overwriting)")),
        },
    }
}

/// Serializes `project` once and atomically persists it if the on-disk file has
/// not diverged from `last_saved_json`.
pub fn persist_if_unchanged(
    project: &ProjectState,
    path: &Path,
    last_saved_json: Option<&[u8]>,
) -> Result<Vec<u8>, PersistError> {
    let bytes = serde_json::to_string_pretty(project)
        .map(String::into_bytes)
        .map_err(|e| PersistError::Failed(format!("project JSON error: {e}")))?;

    match fs::read(path) {
        Ok(existing) => {
            if last_saved_json != Some(existing.as_slice()) {
                return Err(PersistError::Conflict);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(PersistError::Failed(format!("project I/O error: {err}")));
        }
    }

    write_bytes_atomic(&bytes, path).map_err(PersistError::Failed)?;
    Ok(bytes)
}

/// Returns `dir/{stem}.{ext}` if unused, otherwise appends `-2`, `-3`, ...
pub fn unique_export_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let candidate = dir.join(format!("{stem}.{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    for suffix in 2..=u32::MAX {
        let next = dir.join(format!("{stem}-{suffix}.{ext}"));
        if !next.exists() {
            return next;
        }
    }
    candidate
}

#[allow(clippy::ptr_arg)] // iced::Subscription::run_with requires fn(&D) where D: Hash + 'static
pub fn watch_project_file(path: &PathBuf) -> impl iced::futures::Stream<Item = WatchEvent> + use<> {
    let target = path.clone();
    iced::stream::channel(16, move |mut output: mpsc::Sender<WatchEvent>| async move {
        let Some(target_name) = target.file_name().map(std::ffi::OsStr::to_os_string) else {
            let _ = output
                .send(WatchEvent::Error(
                    "project path has no filename to watch".to_string(),
                ))
                .await;
            return;
        };
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let (raw_tx, mut raw_rx) = mpsc::unbounded();
        let watcher_result =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(event) = res else {
                    return;
                };
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                if event
                    .paths
                    .iter()
                    .any(|p| p.file_name() == Some(target_name.as_os_str()))
                {
                    let _ = raw_tx.unbounded_send(());
                }
            });

        let mut watcher = match watcher_result {
            Ok(w) => w,
            Err(err) => {
                let _ = output
                    .send(WatchEvent::Error(format!("watcher init failed: {err}")))
                    .await;
                return;
            }
        };
        if let Err(err) = watcher.watch(&parent, RecursiveMode::NonRecursive) {
            let _ = output
                .send(WatchEvent::Error(format!("watcher failed: {err}")))
                .await;
            return;
        }

        while let Some(()) = raw_rx.next().await {
            if output.send(WatchEvent::Changed).await.is_err() {
                break;
            }
        }
        drop(watcher);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "beat-maker-gui-sync-{label}-{}-{seq}",
            std::process::id()
        ))
    }

    #[test]
    fn parse_project_arg_handles_both_forms_and_errors() {
        assert_eq!(parse_project_arg_from(["--other"]).unwrap(), None);
        assert_eq!(
            parse_project_arg_from(["--project", "foo.json"]).unwrap(),
            Some(PathBuf::from("foo.json"))
        );
        assert_eq!(
            parse_project_arg_from(["--project=bar.json"]).unwrap(),
            Some(PathBuf::from("bar.json"))
        );
        assert!(parse_project_arg_from(["--project"]).is_err());
        assert!(parse_project_arg_from(["--project="]).is_err());
    }

    #[test]
    fn resolve_soundfont_path_accepts_valid_and_rejects_traversal() {
        assert_eq!(resolve_soundfont_path(BUILTIN_SYNTH_NAME).unwrap(), None);
        assert_eq!(
            resolve_soundfont_path("GeneralUser.sf2").unwrap(),
            Some(PathBuf::from(SOUNDFONTS_DIR).join("GeneralUser.sf2"))
        );
        assert!(resolve_soundfont_path("Kit.SF2").is_ok());

        assert!(resolve_soundfont_path("../secret.sf2").is_err());
        assert!(resolve_soundfont_path("/abs/path.sf2").is_err());
        assert!(resolve_soundfont_path("sub/dir.sf2").is_err());
        assert!(resolve_soundfont_path("notes.txt").is_err());
        assert!(resolve_soundfont_path("   ").is_err());
    }

    #[test]
    fn corrupt_project_returns_none_path_and_preserves_file() {
        let dir = unique_temp_dir("corrupt");
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("broken.json");
        let original = b"{ not valid json";
        fs::write(&path, original).expect("write corrupt file");

        let boot = load_boot_project(Ok(Some(path.clone())));
        assert!(boot.project_path.is_none());
        assert!(boot.error.is_some());
        assert_eq!(fs::read(&path).expect("read corrupt file"), original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_if_unchanged_detects_external_modification() {
        let dir = unique_temp_dir("conflict");
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("project.json");

        let project = ProjectState::demo_preset();
        let saved_bytes = persist_if_unchanged(&project, &path, None).expect("initial save");

        fs::write(&path, b"{ \"bpm\": 99 }").expect("simulate external edit");
        let err = persist_if_unchanged(&project, &path, Some(&saved_bytes)).unwrap_err();
        assert!(matches!(err, PersistError::Conflict));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_export_path_appends_numeric_suffix() {
        let dir = unique_temp_dir("export-unique");
        fs::create_dir_all(&dir).expect("create temp dir");

        let first = unique_export_path(&dir, "beat-maker_120bpm", "wav");
        assert_eq!(first, dir.join("beat-maker_120bpm.wav"));
        fs::write(&first, b"x").expect("write first");

        let second = unique_export_path(&dir, "beat-maker_120bpm", "wav");
        assert_eq!(second, dir.join("beat-maker_120bpm-2.wav"));
        fs::write(&second, b"y").expect("write second");

        let third = unique_export_path(&dir, "beat-maker_120bpm", "wav");
        assert_eq!(third, dir.join("beat-maker_120bpm-3.wav"));

        let _ = fs::remove_dir_all(&dir);
    }
}
