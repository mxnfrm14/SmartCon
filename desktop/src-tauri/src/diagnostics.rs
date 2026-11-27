//! Diagnostics commands: USB/driver report, log folder, Device Manager, and
//! the CP210x driver installation flow.
//!
//! Driver flow (brief Phase 4): only offered when a *present* CP210x has no
//! working driver. The official Silicon Labs package is bundled as a resource
//! (`drivers/cp210x/silabser.inf`, added in Phase 6 once redistribution is
//! checked); without it the user is sent to the official download page. The
//! UI asks for confirmation first; only `pnputil` is elevated (UAC prompt),
//! never SmartCon itself. Windows refuses driver packages that are not signed.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use smartcon_engine::diagnostics::Report;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{AppState, popup};

/// Official Silicon Labs CP210x VCP driver page (fixed here, never from the UI).
const DRIVER_PAGE: &str = "https://www.silabs.com/developer-tools/usb-to-uart-bridge-vcp-drivers";
/// Bundled driver package, relative to the resource directory.
const BUNDLED_INF: &str = "drivers/cp210x/silabser.inf";
pub const DRIVER_DONE_EVENT: &str = "driver://done";

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DriverOutcome {
    Installed,
    RebootRequired,
    /// `pnputil` added the package but no device took it (already up to date
    /// or no matching device plugged in).
    NotApplied,
    /// The user declined the UAC prompt.
    Cancelled,
    Failed { code: u32 },
}

#[derive(Default)]
pub struct DriverState {
    installing: Mutex<bool>,
    /// Result kept until the UI takes it: the UAC prompt takes focus, so the
    /// popup is usually destroyed by the time pnputil ends.
    result: Mutex<Option<DriverOutcome>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsView {
    report: Report,
    /// Copyable plain-text version.
    text: String,
    driver_bundled: bool,
    driver_installing: bool,
}

fn bundled_inf(app: &AppHandle) -> Option<PathBuf> {
    let path = app.path().resource_dir().ok()?.join(BUNDLED_INF);
    path.is_file().then_some(path)
}

#[tauri::command]
pub async fn get_diagnostics(app: AppHandle) -> Result<DiagnosticsView, String> {
    let handle = app.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        handle.state::<AppState>().with_engine(|e| e.diagnose())
    })
    .await
    .map_err(|e| e.to_string())?
    .flatten()
    .ok_or("diagnostics unavailable")?;
    let header = vec![
        ("SmartCon".to_string(), env!("CARGO_PKG_VERSION").to_string()),
        ("Windows".to_string(), windows_version()),
        ("Time".to_string(), local_time()),
        (
            "Logs".to_string(),
            smartcon_engine::logging::default_dir().display().to_string(),
        ),
    ];
    let state = app.state::<DriverState>();
    Ok(DiagnosticsView {
        text: report.to_text(&header),
        report,
        driver_bundled: bundled_inf(&app).is_some(),
        driver_installing: *state.installing.lock().unwrap_or_else(|e| e.into_inner()),
    })
}

#[tauri::command]
pub fn open_log_folder() -> Result<(), String> {
    let dir = smartcon_engine::logging::default_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    shell_open(&dir.display().to_string())
}

/// Device Manager (to re-enable a disabled device). Windows asks for
/// elevation itself if needed.
#[tauri::command]
pub fn open_device_manager() -> Result<(), String> {
    shell_open("devmgmt.msc")
}

#[tauri::command]
pub fn open_driver_page() -> Result<(), String> {
    shell_open(DRIVER_PAGE)
}

/// Starts the elevated install in the background; the outcome arrives via
/// [`take_driver_result`] (and the `driver://done` event). The UI has
/// already asked the user to confirm.
#[tauri::command]
pub fn install_driver(app: AppHandle, state: State<'_, DriverState>) -> Result<(), String> {
    let inf = bundled_inf(&app).ok_or("driver package not bundled")?;
    {
        let mut installing = state.installing.lock().unwrap_or_else(|e| e.into_inner());
        if *installing {
            return Err("already installing".into());
        }
        *installing = true;
    }
    tracing::info!(inf = %inf.display(), "installing CP210x driver");
    std::thread::Builder::new()
        .name("driver-install".into())
        .spawn(move || {
            let outcome = run_pnputil(&inf);
            tracing::info!(?outcome, "driver install finished");
            let state = app.state::<DriverState>();
            *state.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            *state.installing.lock().unwrap_or_else(|e| e.into_inner()) = false;
            // Bring the popup back so the user sees the outcome.
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                popup::show_default(&handle);
                let _ = handle.emit_to(popup::LABEL, DRIVER_DONE_EVENT, ());
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn take_driver_result(state: State<'_, DriverState>) -> Option<DriverOutcome> {
    state.result.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// ----------------------------------------------------------------- Windows

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens a folder, URL or `.msc` with its default handler.
fn shell_open(target: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (verb, file) = (wide("open"), wide(target));
    // SAFETY: NUL-terminated strings that outlive the call.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value > 32 on success.
    if rc as usize > 32 {
        Ok(())
    } else {
        Err(format!("cannot open {target} (error {})", rc as usize))
    }
}

/// `pnputil /add-driver <inf> /install`, elevated through a UAC prompt.
fn run_pnputil(inf: &std::path::Path) -> DriverOutcome {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let file = wide(&format!(r"{system}\System32\pnputil.exe"));
    let params = wide(&format!("/add-driver \"{}\" /install", inf.display()));
    let verb = wide("runas");
    // SAFETY: zeroed POD struct, then the required fields.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: `info` and its strings are valid for the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: no other call in between.
        let error = unsafe { GetLastError() };
        return if error == ERROR_CANCELLED {
            DriverOutcome::Cancelled
        } else {
            DriverOutcome::Failed { code: error }
        };
    }
    if info.hProcess.is_null() {
        return DriverOutcome::Failed { code: 0 };
    }
    let mut code = 0u32;
    // SAFETY: process handle owned here, closed once.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    match code {
        0 => DriverOutcome::Installed,
        3010 => DriverOutcome::RebootRequired, // ERROR_SUCCESS_REBOOT_REQUIRED
        259 => DriverOutcome::NotApplied,      // ERROR_NO_MORE_ITEMS
        code => DriverOutcome::Failed { code },
    }
}

fn windows_version() -> String {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let Ok(key) = key else {
        return "unknown".into();
    };
    let build: String = key.get_value("CurrentBuild").unwrap_or_default();
    let ubr: u32 = key.get_value("UBR").unwrap_or_default();
    let display: String = key.get_value("DisplayVersion").unwrap_or_default();
    format!("build {build}.{ubr} ({display})")
}

fn local_time() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: plain out-struct.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
