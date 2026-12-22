use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_MODEL: &str = "gemini-flash-latest";
pub const MODEL_PRESETS: [&str; 2] = ["gemini-flash-latest", "gemini-pro-latest"];

const APP_DIR_NAME: &str = "beat-maker";
const SETTINGS_FILE_NAME: &str = "settings.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Saved,
    EnvVar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSettings {
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
}

fn default_model() -> String {
    DEFAULT_MODEL.to_string()
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: default_model(),
        }
    }
}

impl AiSettings {
    pub fn normalized_model(&self) -> &str {
        let trimmed = self.model.trim();
        if trimmed.is_empty() {
            DEFAULT_MODEL
        } else {
            trimmed
        }
    }

    pub fn effective_api_key_with_env(&self, env_key: Option<&str>) -> Option<(String, KeySource)> {
        let saved = self.api_key.trim();
        if !saved.is_empty() {
            return Some((saved.to_string(), KeySource::Saved));
        }
        let from_env = env_key?.trim();
        if !from_env.is_empty() {
            return Some((from_env.to_string(), KeySource::EnvVar));
        }
        None
    }
}

#[cfg(target_os = "macos")]
fn settings_path_from_env(home: Option<PathBuf>) -> Option<PathBuf> {
    home.map(|h| {
        h.join("Library")
            .join("Application Support")
            .join(APP_DIR_NAME)
            .join(SETTINGS_FILE_NAME)
    })
}

#[cfg(target_os = "windows")]
fn settings_path_from_env(appdata: Option<PathBuf>) -> Option<PathBuf> {
    appdata
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join(APP_DIR_NAME).join(SETTINGS_FILE_NAME))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn settings_path_from_env(
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(xdg.join(APP_DIR_NAME).join(SETTINGS_FILE_NAME));
    }
    home.map(|h| {
        h.join(".config")
            .join(APP_DIR_NAME)
            .join(SETTINGS_FILE_NAME)
    })
}

pub fn settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        settings_path_from_env(home)
    }
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        settings_path_from_env(appdata)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        settings_path_from_env(home, xdg)
    }
}

pub fn load_settings() -> AiSettings {
    match settings_path() {
        Some(path) => load_settings_from(&path),
        None => AiSettings::default(),
    }
}

pub fn load_settings_from(path: &Path) -> AiSettings {
    let Ok(bytes) = fs::read(path) else {
        return AiSettings::default();
    };
    let mut settings: AiSettings = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(_) => return AiSettings::default(),
    };
    if settings.model.trim().is_empty() {
        settings.model = default_model();
    }
    settings
}

pub fn save_settings(settings: &AiSettings) -> Result<PathBuf, String> {
    let path =
        settings_path().ok_or_else(|| "Could not determine OS config directory".to_string())?;
    save_settings_to(settings, &path)?;
    Ok(path)
}

pub fn save_settings_to(settings: &AiSettings, path: &Path) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p)
                .map_err(|err| format!("Failed to create config directory: {err}"))?;
            p
        }
        _ => Path::new("."),
    };

    let normalized = AiSettings {
        api_key: settings.api_key.trim().to_string(),
        model: settings.normalized_model().to_string(),
    };
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|err| format!("Failed to serialize settings: {err}"))?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".settings-tmp-{}-{seq}.json", std::process::id()));

    let write_result = (|| -> Result<(), String> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options
            .open(&tmp_path)
            .map_err(|err| format!("Failed to open temporary settings file: {err}"))?;
        file.write_all(json.as_bytes())
            .map_err(|err| format!("Failed to write settings file: {err}"))?;
        file.write_all(b"\n")
            .map_err(|err| format!("Failed to write settings newline: {err}"))?;
        file.flush()
            .map_err(|err| format!("Failed to flush settings file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("Failed to sync settings file: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|err| format!("Failed to set settings file permissions: {err}"))?;
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Failed to replace settings file: {err}"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "beat-maker-gui-settings-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn default_model_is_gemini_flash_latest() {
        let settings = AiSettings::default();
        assert_eq!(settings.model, "gemini-flash-latest");
        assert!(settings.api_key.is_empty());
        assert_eq!(settings.normalized_model(), "gemini-flash-latest");
    }

    #[test]
    fn round_trip_save_and_load() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("beat-maker").join("settings.json");

        let saved = AiSettings {
            api_key: "  test-placeholder-key  ".to_string(),
            model: "gemini-2.5-pro".to_string(),
        };
        save_settings_to(&saved, &path).expect("save should succeed");

        let loaded = load_settings_from(&path);
        assert_eq!(loaded.api_key, "test-placeholder-key");
        assert_eq!(loaded.model, "gemini-2.5-pro");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .expect("metadata should exist")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_api_key_prefers_saved_over_env() {
        let with_saved = AiSettings {
            api_key: "saved-key".to_string(),
            model: DEFAULT_MODEL.to_string(),
        };
        assert_eq!(
            with_saved.effective_api_key_with_env(Some("env-key")),
            Some(("saved-key".to_string(), KeySource::Saved))
        );

        let empty_saved = AiSettings::default();
        assert_eq!(
            empty_saved.effective_api_key_with_env(Some("env-key")),
            Some(("env-key".to_string(), KeySource::EnvVar))
        );
        assert_eq!(empty_saved.effective_api_key_with_env(Some("   ")), None);
        assert_eq!(empty_saved.effective_api_key_with_env(None), None);
    }

    #[test]
    fn load_missing_or_blank_model_falls_back_to_default() {
        let dir = unique_temp_dir("fallback");
        let path = dir.join("settings.json");
        assert_eq!(load_settings_from(&path), AiSettings::default());

        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(&path, r#"{"api_key":"k","model":"   "}"#).expect("write json");
        let loaded = load_settings_from(&path);
        assert_eq!(loaded.api_key, "k");
        assert_eq!(loaded.model, DEFAULT_MODEL);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn overwriting_world_readable_settings_yields_0600() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_temp_dir("overwrite-mode");
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("settings.json");

        fs::write(&path, r#"{"api_key":"old","model":"gemini-flash-latest"}"#)
            .expect("write initial file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("set 0644");

        let updated = AiSettings {
            api_key: "new-secret-key".to_string(),
            model: DEFAULT_MODEL.to_string(),
        };
        save_settings_to(&updated, &path).expect("atomic overwrite should succeed");

        let mode = fs::metadata(&path)
            .expect("metadata should exist")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = load_settings_from(&path);
        assert_eq!(loaded, updated);

        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read temp dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
