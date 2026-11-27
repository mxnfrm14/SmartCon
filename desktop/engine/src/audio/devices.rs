//! Audio device selection (Phase 5 step 7): endpoint enumeration, the saved
//! endpoint → device policy, and the one-time mapping of the Python app's
//! device labels to endpoint IDs.
//!
//! Selections are WASAPI endpoint IDs (`IMMDevice::GetId`); the empty string
//! means "Windows default" (default endpoint for the eConsole role, resolved
//! once when the stream opens, like Python's `desktop_output_device`).
//!
//! Missing saved device (unplugged or disabled) when a stream opens → the
//! Windows default is used and a warning is logged. This mirrors what the
//! Python app does when its saved label is not in the device list (the
//! picker falls back to "Périphérique Windows par défaut"), except that the
//! saved ID is kept, so the device is used again once it is back.

use serde::Serialize;

/// Python's label for "Windows default" (`tray_app.py`).
pub const PYTHON_DEFAULT_LABEL: &str = "Périphérique Windows par défaut";
/// PortAudio's MME host API truncates device names to 31 characters.
const MME_NAME_CHARS: usize = 31;

/// An audio endpoint as shown in the pickers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: String,
    pub name: String,
}

/// Active render and capture endpoints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DeviceList {
    pub outputs: Vec<Endpoint>,
    pub inputs: Vec<Endpoint>,
}

/// Render (output) or capture (input) side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Output,
    Input,
}

/// Which endpoint a stream opens for a saved selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection<'a> {
    /// "Windows default" selected.
    Default,
    /// The saved endpoint, present and active.
    Endpoint(&'a str),
    /// The saved endpoint is missing or inactive: Windows default instead.
    MissingUseDefault,
}

/// Device policy at stream open. `active` tells whether an endpoint ID is
/// present and active right now.
pub fn select<'a>(saved: &'a str, active: impl FnOnce(&str) -> bool) -> Selection<'a> {
    if saved.is_empty() {
        Selection::Default
    } else if active(saved) {
        Selection::Endpoint(saved)
    } else {
        Selection::MissingUseDefault
    }
}

/// Outcome of mapping a Python device label to an endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegacyMatch {
    /// Python's "Windows default" (or no label).
    Default,
    Found(String),
    /// Several endpoints have that name.
    Ambiguous,
    NotFound,
}

impl LegacyMatch {
    /// Endpoint ID to save: anything but a unique match → Windows default.
    pub fn endpoint_id(&self) -> String {
        match self {
            Self::Found(id) => id.clone(),
            _ => String::new(),
        }
    }
}

/// Splits a Python label `"<name> [<host API>]"`, optionally followed by
/// `" (<index>)"` (added on duplicate labels), into name and host API.
fn parse_label(label: &str) -> (&str, Option<&str>) {
    let mut rest = label.trim_end();
    if let Some(open) = rest.rfind(" (")
        && rest.ends_with(')')
        && rest[open + 2..rest.len() - 1].chars().all(|c| c.is_ascii_digit())
        && open + 3 < rest.len()
        && rest[..open].ends_with(']')
    {
        rest = &rest[..open];
    }
    if rest.ends_with(']')
        && let Some(open) = rest.rfind(" [")
    {
        return (&rest[..open], Some(&rest[open + 2..rest.len() - 1]));
    }
    (rest, None)
}

/// Maps a Python device label to one of `endpoints` by friendly name.
/// PortAudio's WASAPI and DirectSound names are the endpoint friendly name;
/// MME names are truncated to 31 characters, so they match by prefix.
pub fn match_legacy(label: &str, endpoints: &[Endpoint]) -> LegacyMatch {
    let label = label.trim();
    if label.is_empty() || label == PYTHON_DEFAULT_LABEL {
        return LegacyMatch::Default;
    }
    let (name, host) = parse_label(label);
    let mut found: Vec<&Endpoint> = endpoints.iter().filter(|e| e.name == name).collect();
    if found.is_empty() && host == Some("MME") && name.chars().count() == MME_NAME_CHARS {
        found = endpoints.iter().filter(|e| e.name.starts_with(name)).collect();
    }
    match found.as_slice() {
        [] => LegacyMatch::NotFound,
        [one] => LegacyMatch::Found(one.id.clone()),
        _ => LegacyMatch::Ambiguous,
    }
}

/// Active endpoints, enumerated on a short-lived COM MTA thread (callers may
/// be on an STA UI thread).
pub fn list() -> Result<DeviceList, String> {
    #[cfg(windows)]
    {
        on_mta(super::endpoints::list)?
    }
    #[cfg(not(windows))]
    {
        Err("audio devices are only supported on Windows".into())
    }
}

/// Friendly name of an endpoint that may be unplugged or disabled (shown for
/// a saved device that is not active).
pub fn name_of(id: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let id = id.to_owned();
        on_mta(move || super::endpoints::name_of(&id)).ok().flatten()
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        None
    }
}

#[cfg(windows)]
fn on_mta<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    std::thread::Builder::new()
        .name("audio-devices".into())
        .spawn(move || {
            let _com = super::ComGuard::mta();
            f()
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "device enumeration panicked".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, name: &str) -> Endpoint {
        Endpoint {
            id: id.into(),
            name: name.into(),
        }
    }

    fn outputs() -> Vec<Endpoint> {
        vec![
            ep("{out-1}", "Speakers (Realtek(R) Audio)"),
            ep("{out-2}", "Headphones (HyperX Cloud Alpha Wireless)"),
            ep("{out-3}", "Speakers (USB Audio Device)"),
            ep("{out-4}", "Speakers (USB Audio Device)"),
        ]
    }

    #[test]
    fn parses_python_labels() {
        assert_eq!(parse_label("Mic (X) [Windows WASAPI]"), ("Mic (X)", Some("Windows WASAPI")));
        assert_eq!(parse_label("Mic (X) [MME] (12)"), ("Mic (X)", Some("MME")));
        assert_eq!(parse_label("Speakers (2)"), ("Speakers (2)", None));
        assert_eq!(parse_label("Mic (X) [Windows DirectSound]"), ("Mic (X)", Some("Windows DirectSound")));
    }

    #[test]
    fn legacy_default_label() {
        assert_eq!(match_legacy(PYTHON_DEFAULT_LABEL, &outputs()), LegacyMatch::Default);
        assert_eq!(match_legacy("", &outputs()), LegacyMatch::Default);
        assert_eq!(LegacyMatch::Default.endpoint_id(), "");
    }

    #[test]
    fn legacy_exact_match() {
        let m = match_legacy("Speakers (Realtek(R) Audio) [Windows WASAPI]", &outputs());
        assert_eq!(m, LegacyMatch::Found("{out-1}".into()));
        assert_eq!(m.endpoint_id(), "{out-1}");
        // Duplicate-label suffix and DirectSound host.
        let m = match_legacy("Headphones (HyperX Cloud Alpha Wireless) [Windows DirectSound] (7)", &outputs());
        assert_eq!(m, LegacyMatch::Found("{out-2}".into()));
    }

    #[test]
    fn legacy_mme_truncated_name_matches_by_prefix() {
        // PortAudio MME: first 31 characters of the friendly name.
        let truncated: String = "Headphones (HyperX Cloud Alpha Wireless)".chars().take(31).collect();
        let m = match_legacy(&format!("{truncated} [MME]"), &outputs());
        assert_eq!(m, LegacyMatch::Found("{out-2}".into()));
        // No prefix matching for other host APIs.
        let m = match_legacy(&format!("{truncated} [Windows WASAPI]"), &outputs());
        assert_eq!(m, LegacyMatch::NotFound);
    }

    #[test]
    fn legacy_ambiguous_or_missing_gives_default() {
        let m = match_legacy("Speakers (USB Audio Device) [Windows WASAPI]", &outputs());
        assert_eq!(m, LegacyMatch::Ambiguous);
        assert_eq!(m.endpoint_id(), "");
        let m = match_legacy("Casque (Bluetooth) [Windows WASAPI]", &outputs());
        assert_eq!(m, LegacyMatch::NotFound);
        assert_eq!(m.endpoint_id(), "");
        assert_eq!(match_legacy("Anything [MME]", &[]), LegacyMatch::NotFound);
    }

    #[test]
    fn missing_saved_device_falls_back_to_default() {
        assert_eq!(select("", |_| unreachable!()), Selection::Default);
        assert_eq!(select("{out-1}", |id| id == "{out-1}"), Selection::Endpoint("{out-1}"));
        assert_eq!(select("{gone}", |_| false), Selection::MissingUseDefault);
    }
}
