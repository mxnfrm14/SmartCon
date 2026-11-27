//! "Start with Windows": `HKCU\...\Run\SmartCon` = "<exe>" --startup
//! (same value name as the Python app, so it is replaced, never duplicated).
//!
//! Writing is blocked in debug builds unless `SMARTCON_ALLOW_AUTOSTART=1`,
//! so a dev build never replaces the Python entry by accident.

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "SmartCon";

pub fn enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, KEY_READ)
        .and_then(|key| key.get_value::<String, _>(VALUE))
        .is_ok()
}

pub fn locked() -> bool {
    cfg!(debug_assertions) && std::env::var("SMARTCON_ALLOW_AUTOSTART").map_or(true, |v| v != "1")
}

pub fn set(enable: bool) -> Result<(), String> {
    if locked() {
        return Err("Start with Windows cannot be changed from a development build".into());
    }
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags(RUN_KEY, KEY_READ | KEY_SET_VALUE)
        .map_err(|e| e.to_string())?;
    let result = if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        key.set_value(VALUE, &format!("\"{}\" --startup", exe.display()))
    } else {
        match key.delete_value(VALUE) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    result.map_err(|e| e.to_string())?;
    tracing::info!(enable, "start with Windows changed");
    Ok(())
}
