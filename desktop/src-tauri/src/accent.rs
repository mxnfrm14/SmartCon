//! Windows accent colour, used as the UI's primary colour.
//!
//! `AccentPalette` holds 8 RGBA shades (light3 … dark3); Windows 11 dark
//! theme uses "light 2" (index 1) for accent fills. Falls back to
//! `AccentColor` (ABGR), then to a default blue.

use serde::Serialize;
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";
const ACCENT_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
const FALLBACK: [u8; 3] = [0x1f, 0x7a, 0xff];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    /// Primary colour, `#rrggbb`.
    pub accent: String,
    /// Readable text colour on top of `accent`.
    pub on_accent: String,
}

fn from_palette() -> Option<[u8; 3]> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(ACCENT_KEY)
        .ok()?;
    let raw = key.get_raw_value("AccentPalette").ok()?;
    let c = raw.bytes.get(4..7)?;
    Some([c[0], c[1], c[2]])
}

fn from_dwm() -> Option<[u8; 3]> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(DWM_KEY)
        .ok()?;
    let abgr: u32 = key.get_value("AccentColor").ok()?;
    Some([abgr as u8, (abgr >> 8) as u8, (abgr >> 16) as u8])
}

pub fn current() -> Appearance {
    let [r, g, b] = from_palette().or_else(from_dwm).unwrap_or(FALLBACK);
    // Relative luminance (sRGB approximation) decides black or white text.
    let lum = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
    Appearance {
        accent: format!("#{r:02x}{g:02x}{b:02x}"),
        on_accent: if lum > 150.0 { "#000000" } else { "#ffffff" }.into(),
    }
}
