//! Strings shown by the Rust side (tray menu, message boxes).
//! English only for now; add a table per language later.

pub fn text(key: &str) -> &'static str {
    match key {
        "open" => "Open SmartCon",
        "start" => "Start",
        "stop" => "Stop",
        "quit" => "Quit",
        "stateStopped" => "Stopped",
        "stateConnecting" => "Connecting…",
        "stateConnected" => "Connected",
        "stateCall" => "Call in progress",
        "stateMedia" => "Audio active",
        "stateError" => "Error",
        "alreadyRunning" => {
            "SmartCon is already running (maybe the previous version).\nQuit it from its notification area icon first."
        }
        _ => "?",
    }
}
