//! Settings file compatible with the Python app (`%APPDATA%\SmartCon\settings.json`).
//!
//! Legacy keys are kept with the same names and types so the Python app can
//! still read the file. Unknown keys are preserved. `version: 2` is added.
//!
//! Audio devices (Phase 5 step 7): the Rust app stores endpoint IDs in
//! `output_endpoint` / `microphone_endpoint` ("" = Windows default) and never
//! rewrites the Python labels `output` / `microphone`. When an endpoint key
//! is absent, it is mapped once from the Python label by friendly name
//! ([`Settings::migrate_devices`]); ambiguous or unknown → Windows default.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::audio::devices::{self, DeviceList, LegacyMatch};
use crate::model::AudioOptions;

pub const VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub version: u32,
    /// Saved serial port, e.g. "COM3" (auto-detection comes in Phase 3).
    #[serde(default)]
    pub port: String,
    /// Python output device label (`"<name> [<host API>]"`); read once to
    /// fill `output_endpoint`, never written by the Rust app.
    #[serde(default)]
    pub output: String,
    /// Python microphone label, same rules as `output`.
    #[serde(default)]
    pub microphone: String,
    /// Output endpoint ID; "" = Windows default; `None` = not mapped yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_endpoint: Option<String>,
    /// Microphone endpoint ID, same rules as `output_endpoint`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone_endpoint: Option<String>,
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
            output_endpoint: None,
            microphone_endpoint: None,
            no_mic: false,
            auto_bridge: true,
            windows_ducking: true,
            extra: Map::new(),
        }
    }
}

/// Partial update sent by the UI; every setting is saved as soon as it changes.
/// `output` / `microphone` are endpoint IDs ("" = Windows default).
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
            self.output_endpoint = Some(v);
        }
        if let Some(v) = patch.microphone {
            self.microphone_endpoint = Some(v);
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

    /// An endpoint key still has to be mapped from a Python label.
    pub fn needs_device_migration(&self) -> bool {
        self.output_endpoint.is_none() || self.microphone_endpoint.is_none()
    }

    /// Fills missing endpoint keys from the Python labels by friendly name
    /// (once: the caller saves the result). Ambiguous or unknown → Windows
    /// default, logged. Returns true if anything changed.
    pub fn migrate_devices(&mut self, devices: &DeviceList) -> bool {
        let mut changed = false;
        for (kind, label, endpoints, target) in [
            ("output", &self.output, &devices.outputs, &mut self.output_endpoint),
            ("microphone", &self.microphone, &devices.inputs, &mut self.microphone_endpoint),
        ] {
            if target.is_some() {
                continue;
            }
            let found = devices::match_legacy(label, endpoints);
            match &found {
                LegacyMatch::Default => {}
                LegacyMatch::Found(id) => tracing::info!(kind, %label, endpoint = %id, "legacy device mapped"),
                LegacyMatch::Ambiguous => {
                    tracing::warn!(kind, %label, "legacy device is ambiguous, using the Windows default")
                }
                LegacyMatch::NotFound => {
                    tracing::warn!(kind, %label, "legacy device not found, using the Windows default")
                }
            }
            *target = Some(found.endpoint_id());
            changed = true;
        }
        changed
    }

    /// Audio options for the bridge ("" = Windows default).
    pub fn audio_options(&self) -> AudioOptions {
        AudioOptions {
            output: self.output_endpoint.clone().unwrap_or_default(),
            microphone: self.microphone_endpoint.clone().unwrap_or_default(),
            listen_only: self.no_mic,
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

    fn endpoint(id: &str, name: &str) -> devices::Endpoint {
        devices::Endpoint {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn device_ids_round_trip_with_legacy_labels_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let python = r#"{"port":"COM3","output":"Casque (HyperX) [Windows WASAPI]","microphone":"Périphérique Windows par défaut","no_mic":true,"auto_bridge":false,"windows_ducking":true}"#;
        fs::write(&path, python).unwrap();
        let store = SettingsStore::new(&path);
        let mut s = store.load();
        assert!(s.needs_device_migration());
        s.apply(SettingsPatch {
            output: Some("{0.0.0.00000000}.{out}".into()),
            microphone: Some(String::new()),
            ..Default::default()
        });
        assert!(!s.needs_device_migration());
        store.save(&s).unwrap();

        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert_eq!(raw["output_endpoint"], "{0.0.0.00000000}.{out}");
        assert_eq!(raw["microphone_endpoint"], "");
        // The Python keys are unchanged, with the same types.
        let before: Value = serde_json::from_str(python).unwrap();
        for (key, value) in before.as_object().unwrap() {
            assert_eq!(&raw[key], value, "legacy key {key} changed");
        }

        let again = store.load();
        assert_eq!(again, s);
        let options = again.audio_options();
        assert_eq!(options.output, "{0.0.0.00000000}.{out}");
        assert_eq!(options.microphone, "");
        assert!(options.listen_only);
    }

    #[test]
    fn legacy_labels_are_mapped_once() {
        let devices = DeviceList {
            outputs: vec![
                endpoint("{o1}", "Casque (HyperX)"),
                endpoint("{o2}", "Speakers (USB)"),
                endpoint("{o3}", "Speakers (USB)"),
            ],
            inputs: vec![endpoint("{i1}", "Microphone (HyperX)")],
        };
        // Exact match + Python's default label.
        let mut s = Settings {
            output: "Casque (HyperX) [Windows WASAPI]".into(),
            microphone: "Périphérique Windows par défaut".into(),
            ..Settings::default()
        };
        assert!(s.migrate_devices(&devices));
        assert_eq!(s.output_endpoint.as_deref(), Some("{o1}"));
        assert_eq!(s.microphone_endpoint.as_deref(), Some(""));
        // Done once: a later run (even with other devices) changes nothing.
        assert!(!s.migrate_devices(&DeviceList::default()));
        assert_eq!(s.output_endpoint.as_deref(), Some("{o1}"));
        assert_eq!(s.output, "Casque (HyperX) [Windows WASAPI]");

        // Ambiguous and missing → Windows default; labels kept.
        let mut s = Settings {
            output: "Speakers (USB) [Windows WASAPI] (12)".into(),
            microphone: "Mic (Gone) [MME]".into(),
            ..Settings::default()
        };
        assert!(s.migrate_devices(&devices));
        assert_eq!(s.output_endpoint.as_deref(), Some(""));
        assert_eq!(s.microphone_endpoint.as_deref(), Some(""));
        assert_eq!(s.microphone, "Mic (Gone) [MME]");

        // A device chosen in the Rust app is never overwritten.
        let mut s = Settings {
            output: "Casque (HyperX) [Windows WASAPI]".into(),
            output_endpoint: Some("{o2}".into()),
            ..Settings::default()
        };
        assert!(s.migrate_devices(&devices));
        assert_eq!(s.output_endpoint.as_deref(), Some("{o2}"));
        assert_eq!(s.microphone_endpoint.as_deref(), Some(""));
    }

    #[test]
    fn patch_rejects_unknown_fields() {
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"port":"COM9"}"#).is_err());
        let p: SettingsPatch = serde_json::from_str(r#"{"windowsDucking":false}"#).unwrap();
        assert_eq!(p.windows_ducking, Some(false));
    }
}
