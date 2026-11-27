//! Settings shared state and the view sent to the UI.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use smartcon_engine::audio::devices;
use smartcon_engine::settings::{Settings, SettingsPatch, SettingsStore};

use crate::autostart;

pub struct SettingsState {
    store: SettingsStore,
    current: Mutex<Settings>,
}

/// Debug builds use `%APPDATA%\SmartCon-dev` so development never rewrites
/// the Python app's file; it is seeded once from the real file if present.
fn path() -> PathBuf {
    let real = SettingsStore::default_path();
    if !cfg!(debug_assertions) {
        return real;
    }
    let dev = real
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&real)
        .join("SmartCon-dev")
        .join("settings.json");
    if !dev.exists() && real.exists() {
        if let Some(dir) = dev.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(&real, &dev);
    }
    dev
}

impl SettingsState {
    pub fn load() -> Self {
        let store = SettingsStore::new(path());
        let mut current = store.load();
        tracing::info!(path = %store.path().display(), "settings loaded");
        migrate_devices(&store, &mut current);
        Self {
            store,
            current: Mutex::new(current),
        }
    }

    pub fn get(&self) -> Settings {
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Applies and saves immediately (no Save button).
    pub fn update(&self, patch: SettingsPatch) -> Result<Settings, String> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = current.clone();
        next.apply(patch);
        self.store.save(&next).map_err(|e| {
            tracing::error!(%e, "cannot save settings");
            e.to_string()
        })?;
        *current = next.clone();
        Ok(next)
    }
}

/// Maps the Python device labels to endpoint IDs once and saves the result.
/// If Windows can't list the devices now, the Windows default is used for
/// this run and the mapping is retried at the next launch.
fn migrate_devices(store: &SettingsStore, settings: &mut Settings) {
    if !settings.needs_device_migration() {
        return;
    }
    match devices::list() {
        Ok(list) => {
            if settings.migrate_devices(&list)
                && let Err(e) = store.save(settings)
            {
                tracing::error!(%e, "cannot save the device mapping");
            }
        }
        Err(e) => tracing::warn!(%e, "cannot list audio devices, device mapping postponed"),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    /// Output endpoint ID ("" = Windows default).
    pub output: String,
    /// Microphone endpoint ID ("" = Windows default).
    pub microphone: String,
    pub no_mic: bool,
    pub auto_bridge: bool,
    pub windows_ducking: bool,
    pub start_with_windows: bool,
    /// Start with Windows cannot be changed (development build).
    pub start_with_windows_locked: bool,
}

impl From<Settings> for SettingsView {
    fn from(s: Settings) -> Self {
        Self {
            output: s.output_endpoint.unwrap_or_default(),
            microphone: s.microphone_endpoint.unwrap_or_default(),
            no_mic: s.no_mic,
            auto_bridge: s.auto_bridge,
            windows_ducking: s.windows_ducking,
            start_with_windows: autostart::enabled(),
            start_with_windows_locked: autostart::locked(),
        }
    }
}
