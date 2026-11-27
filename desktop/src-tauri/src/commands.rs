//! IPC commands. Inputs are validated here (typed, `deny_unknown_fields`).

use serde::Serialize;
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
    state.settings.update(patch).map(Into::into)
}

#[tauri::command]
pub fn set_start_with_windows(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsView, String> {
    autostart::set(enabled)?;
    Ok(state.settings.get().into())
}

#[derive(Serialize)]
pub struct Devices {
    outputs: Vec<String>,
    inputs: Vec<String>,
}

/// Simulated until the audio engine exists (Phase 5). The empty string means
/// "Windows default", as in the Python settings.
#[tauri::command]
pub fn list_devices() -> Devices {
    Devices {
        outputs: vec![
            String::new(),
            "Speakers (Realtek Audio)".into(),
            "Headset (USB Audio)".into(),
        ],
        inputs: vec![
            String::new(),
            "Microphone (USB Audio)".into(),
            "Microphone Array (Realtek)".into(),
        ],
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
