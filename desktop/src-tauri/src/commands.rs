//! IPC commands. Inputs are validated here (typed, `deny_unknown_fields`).

use serde::Serialize;
use smartcon_engine::audio::devices::{self, Endpoint};
use smartcon_engine::settings::SettingsPatch;
use smartcon_engine::{Engine, PhoneCommand, PhoneError, Snapshot};
use tauri::{AppHandle, State};

use crate::settings::SettingsView;
use crate::{AppState, accent, autostart, popup};

#[tauri::command]
pub fn get_snapshot(state: State<'_, AppState>) -> Snapshot {
    state.snapshot()
}

#[tauri::command]
pub fn start_bridge(state: State<'_, AppState>) {
    state.with_engine(Engine::start);
}

#[tauri::command]
pub fn stop_bridge(state: State<'_, AppState>) {
    state.with_engine(Engine::stop);
}

#[tauri::command]
pub fn phone_command(state: State<'_, AppState>, command: PhoneCommand) -> Result<(), PhoneError> {
    state
        .with_engine(|e| e.phone_command(command))
        .unwrap_or(Err(PhoneError::Unavailable))
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> SettingsView {
    state.settings.get().into()
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<SettingsView, String> {
    let ducking = patch.windows_ducking;
    let audio = patch.output.is_some() || patch.microphone.is_some() || patch.no_mic.is_some();
    let settings = state.settings.update(patch)?;
    // Applied live if the bridge runs (no serial restart), else at the next start.
    if let Some(enabled) = ducking {
        state.with_engine(|e| e.set_ducking(enabled));
    }
    if audio {
        let options = settings.audio_options();
        state.with_engine(|e| e.set_audio(options));
    }
    Ok(settings.into())
}

#[tauri::command]
pub fn set_start_with_windows(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsView, String> {
    autostart::set(enabled)?;
    Ok(state.settings.get().into())
}

/// A device in the pickers. "Windows default" (id "") is added by the UI.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceEntry {
    id: String,
    /// Windows friendly name; empty if unknown.
    name: String,
    /// False for a saved device that is unplugged or disabled.
    available: bool,
}

#[derive(Serialize)]
pub struct Devices {
    outputs: Vec<DeviceEntry>,
    inputs: Vec<DeviceEntry>,
}

/// Active WASAPI endpoints, re-read each time the popup opens, plus the
/// saved device when it is not active (shown as not connected).
#[tauri::command]
pub fn list_devices(state: State<'_, AppState>) -> Devices {
    let list = devices::list().unwrap_or_else(|e| {
        tracing::warn!(%e, "cannot list audio devices");
        Default::default()
    });
    let settings = state.settings.get();
    let entries = |active: Vec<Endpoint>, saved: Option<String>| {
        let mut entries: Vec<DeviceEntry> = active
            .into_iter()
            .map(|e| DeviceEntry {
                id: e.id,
                name: e.name,
                available: true,
            })
            .collect();
        if let Some(saved) = saved.filter(|id| !id.is_empty() && !entries.iter().any(|e| &e.id == id)) {
            entries.push(DeviceEntry {
                name: devices::name_of(&saved).unwrap_or_default(),
                id: saved,
                available: false,
            });
        }
        entries
    };
    Devices {
        outputs: entries(list.outputs, settings.output_endpoint),
        inputs: entries(list.inputs, settings.microphone_endpoint),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: &'static str,
    debug: bool,
    simulated: bool,
}

#[tauri::command]
pub fn get_app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        debug: cfg!(debug_assertions),
        simulated: state.snapshot().simulated,
    }
}

#[tauri::command]
pub fn get_appearance() -> accent::Appearance {
    accent::current()
}

/// Same shortcut as the Python app: Sound control panel, Communications tab.
#[tauri::command]
pub fn open_windows_communications() -> Result<(), String> {
    std::process::Command::new("control.exe")
        .arg("mmsys.cpl,,3")
        .spawn()
        .map(drop)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn hide_popup(app: AppHandle) {
    popup::hide(&app);
}

#[tauri::command]
pub fn quit(app: AppHandle) {
    crate::shutdown_engine(&app);
    app.exit(0);
}
