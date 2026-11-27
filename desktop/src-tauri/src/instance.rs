//! Legacy single-instance mutex shared with the Python app (`tray_app.py`).

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
};

use crate::tray::locale::text;

const MUTEX_NAME: &str = "Local\\SmartConTray";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns `false` if another SmartCon (Python or Rust) holds the mutex.
/// The handle is intentionally leaked: it must live as long as the process.
pub fn acquire_legacy_mutex() -> bool {
    let name = wide(MUTEX_NAME);
    // SAFETY: valid NUL-terminated wide string; null security attributes.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    // SAFETY: called right after CreateMutexW on the same thread.
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if handle.is_null() {
        tracing::error!("CreateMutexW failed");
        return true; // do not block the app on an unexpected failure
    }
    if already {
        tracing::warn!("another SmartCon instance holds {MUTEX_NAME}");
    }
    !already
}

pub fn show_already_running() {
    let title = wide("SmartCon");
    let body = wide(text("alreadyRunning"));
    // SAFETY: valid NUL-terminated wide strings; no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
}
