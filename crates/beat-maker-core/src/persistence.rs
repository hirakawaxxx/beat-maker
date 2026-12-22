use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::{MAX_BPM, MIN_BPM, ProjectState};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors returned while loading or atomically saving a project JSON file.
#[derive(Debug)]
pub enum PersistenceError {
    Io(std::io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistenceError::Io(err) => write!(f, "project I/O error: {err}"),
            PersistenceError::Json(err) => write!(f, "project JSON error: {err}"),
        }
    }
}

impl std::error::Error for PersistenceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PersistenceError::Io(err) => Some(err),
            PersistenceError::Json(err) => Some(err),
        }
    }
}

impl From<std::io::Error> for PersistenceError {
    fn from(err: std::io::Error) -> Self {
        PersistenceError::Io(err)
    }
}

impl From<serde_json::Error> for PersistenceError {
    fn from(err: serde_json::Error) -> Self {
        PersistenceError::Json(err)
    }
}

/// Loads and deserializes a `ProjectState` from a JSON file, normalizing BPM
/// bounds and repairing stale `next_*_id` counters.
pub fn load_project_json(path: &Path) -> Result<ProjectState, PersistenceError> {
    let raw = fs::read_to_string(path)?;
    let mut project: ProjectState = serde_json::from_str(&raw)?;
    project.bpm = project.bpm.clamp(MIN_BPM, MAX_BPM);

    let min_track_id = project
        .tracks
        .iter()
        .map(|t| t.id.0)
        .max()
        .map_or(1, |id| id.saturating_add(1).max(1));
    project.next_track_id = project.next_track_id.max(min_track_id);

    let min_pattern_id = project
        .patterns
        .iter()
        .map(|p| p.id.0)
        .max()
        .map_or(1, |id| id.saturating_add(1).max(1));
    project.next_pattern_id = project.next_pattern_id.max(min_pattern_id);

    let min_clip_id = project
        .clips
        .iter()
        .map(|c| c.id.0)
        .max()
        .map_or(1, |id| id.saturating_add(1).max(1));
    project.next_clip_id = project.next_clip_id.max(min_clip_id);

    Ok(project)
}

/// Serializes a `ProjectState` as pretty JSON and writes it atomically via
/// a sibling temporary file followed by rename.
pub fn save_project_json_atomic(
    project: &ProjectState,
    path: &Path,
) -> Result<(), PersistenceError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p)?;
            p
        }
        _ => Path::new("."),
    };

    let json = serde_json::to_string_pretty(project)?;
    let tmp_path = unique_temp_path(parent);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(json.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(PersistenceError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PersistenceError::Io(err));
    }

    Ok(())
}

fn unique_temp_path(dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".beat-maker-tmp-{pid}-{seq}.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use std::io::ErrorKind;

    fn unique_test_dir(name: &str) -> PathBuf {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "beat_maker_persistence_{name}_{}_{seq}",
            std::process::id()
        ))
    }

    #[test]
    fn round_trip_save_and_load_creates_parent_dirs() {
        let dir = unique_test_dir("round_trip");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("project.json");

        let mut project = ProjectState::demo_preset();
        project.apply(Command::SetBpm(138)).unwrap();
        project.apply(Command::ToggleMute { track_id: 2 }).unwrap();

        save_project_json_atomic(&project, &path).unwrap();
        assert!(path.exists());

        // No leftover temp files in sibling directory.
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].file_name(), "project.json");

        let loaded = load_project_json(&path).unwrap();
        assert_eq!(loaded, project);

        // Overwrite atomically with updated state.
        project.apply(Command::SetBpm(96)).unwrap();
        save_project_json_atomic(&project, &path).unwrap();
        let reloaded = load_project_json(&path).unwrap();
        assert_eq!(reloaded.bpm, 96);
        assert_eq!(reloaded, project);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_and_corrupt_files_return_errors() {
        let dir = unique_test_dir("errors");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        let err = load_project_json(&missing).unwrap_err();
        match err {
            PersistenceError::Io(io_err) => assert_eq!(io_err.kind(), ErrorKind::NotFound),
            PersistenceError::Json(_) => panic!("expected IO error for missing file"),
        }

        let corrupt = dir.join("corrupt.json");
        fs::write(&corrupt, "{ not valid json").unwrap();
        let err = load_project_json(&corrupt).unwrap_err();
        assert!(matches!(err, PersistenceError::Json(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_project_json_repairs_stale_next_ids_and_clamps_bpm() {
        let dir = unique_test_dir("repair");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hand_edited.json");

        let mut project = ProjectState::demo_preset();
        project.bpm = 0;
        project.next_track_id = 1;
        project.next_pattern_id = 0;
        project.next_clip_id = 2;

        save_project_json_atomic(&project, &path).unwrap();
        let loaded = load_project_json(&path).unwrap();
        assert_eq!(loaded.bpm, MIN_BPM);
        assert_eq!(loaded.next_track_id, 5);
        assert_eq!(loaded.next_pattern_id, 9);
        assert_eq!(loaded.next_clip_id, 27);

        // Also clamp above MAX_BPM.
        project.bpm = 999;
        save_project_json_atomic(&project, &path).unwrap();
        let loaded_high = load_project_json(&path).unwrap();
        assert_eq!(loaded_high.bpm, MAX_BPM);

        let _ = fs::remove_dir_all(&dir);
    }
}
