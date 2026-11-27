//! Settings file compatible with the Python app (`%APPDATA%\SmartCon\settings.json`).
//!
//! Legacy keys are kept with the same names and types so the Python app can
//! still read the file. Unknown keys are preserved. `version: 2` is added.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub version: u32,
    /// Saved serial port, e.g. "COM3" (auto-detection comes in Phase 3).
    #[serde(default)]
    pub port: String,
    /// Output device label (legacy format, mapped to endpoint IDs in Phase 6).
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub microphone: String,
    /// Listen-only mode.
    #[serde(default)]
    pub no_mic: bool,
    #[serde(default = "yes")]
    pub auto_bridge: bool,
    #[serde(default = "yes")]
    pub windows_ducking: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            port: String::new(),
            output: String::new(),
            microphone: String::new(),
            no_mic: false,
            auto_bridge: true,
            windows_ducking: true,
            extra: Map::new(),
        }
    }
}

/// Partial update sent by the UI; every setting is saved as soon as it changes.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPatch {
    pub output: Option<String>,
    pub microphone: Option<String>,
    pub no_mic: Option<bool>,
    pub auto_bridge: Option<bool>,
    pub windows_ducking: Option<bool>,
}

impl Settings {
    pub fn apply(&mut self, patch: SettingsPatch) {
        if let Some(v) = patch.output {
            self.output = v;
        }
        if let Some(v) = patch.microphone {
            self.microphone = v;
        }
        if let Some(v) = patch.no_mic {
            self.no_mic = v;
        }
        if let Some(v) = patch.auto_bridge {
            self.auto_bridge = v;
        }
        if let Some(v) = patch.windows_ducking {
            self.windows_ducking = v;
        }
    }
}

/// Owns the settings file path.
#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `%APPDATA%\SmartCon\settings.json` (shared with the Python app).
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("SmartCon").join("settings.json")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Missing or invalid file → defaults (same behaviour as the Python app).
    pub fn load(&self) -> Settings {
        let mut settings = match fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str::<Settings>(&text).unwrap_or_else(|err| {
                tracing::warn!(path = %self.path.display(), %err, "invalid settings file, using defaults");
                Settings::default()
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(err) => {
                tracing::warn!(path = %self.path.display(), %err, "cannot read settings, using defaults");
                Settings::default()
            }
        };
        settings.version = VERSION;
        settings
    }

    /// Atomic write: `.tmp` then rename, like the Python app.
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut value = settings.clone();
        value.version = VERSION;
        let text = serde_json::to_string_pretty(&value).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_python_file_and_keeps_legacy_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"port":"COM3","output":"Périphérique Windows par défaut","microphone":"Mic [Windows WASAPI]","no_mic":false,"auto_bridge":true,"windows_ducking":false,"future":1}"#,
        )
        .unwrap();
        let store = SettingsStore::new(&path);
        let mut s = store.load();
        assert_eq!(s.port, "COM3");
        assert_eq!(s.output, "Périphérique Windows par défaut");
        assert!(!s.windows_ducking);
        assert_eq!(s.version, VERSION);

        s.apply(SettingsPatch {
            no_mic: Some(true),
            ..Default::default()
        });
        store.save(&s).unwrap();

        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert_eq!(raw["no_mic"], true);
        assert_eq!(raw["port"], "COM3");
        assert_eq!(raw["future"], 1);
        assert!(!path.with_extension("tmp").exists());
    }

    #[test]
    fn missing_or_corrupt_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(SettingsStore::new(&path).load(), Settings::default());
        fs::write(&path, "not json").unwrap();
        let s = SettingsStore::new(&path).load();
        assert!(s.auto_bridge && s.windows_ducking);
    }

    #[test]
    fn patch_rejects_unknown_fields() {
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"port":"COM9"}"#).is_err());
        let p: SettingsPatch = serde_json::from_str(r#"{"windowsDucking":false}"#).unwrap();
        assert_eq!(p.windows_ducking, Some(false));
    }
}
