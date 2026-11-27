//! Tray icons drawn at runtime: the SmartCon waveform plus a state dot.

use smartcon_engine::BridgeState;
use tauri::image::Image;

const SIZE: u32 = 32;
const BARS: [(f32, f32); 5] = [
    (5.0, 10.0),
    (10.0, 18.0),
    (15.0, 26.0),
    (20.0, 18.0),
    (25.0, 10.0),
];
const BAR_HALF_WIDTH: f32 = 1.6;

type Rgb = [u8; 3];

fn dot_color(state: BridgeState) -> Option<Rgb> {
    match state {
        BridgeState::Stopped => None,
        BridgeState::Connecting => Some([0xf5, 0xb0, 0x2e]),
        BridgeState::ConnectedIdle | BridgeState::CallActive | BridgeState::MediaActive => {
            Some([0x2e, 0xd0, 0x5a])
        }
        BridgeState::Error => Some([0xf0, 0x3e, 0x3e]),
    }
}

/// Coverage of an anti-aliased rounded bar centred on `cx` (x) and 14 (y).
fn bar_alpha(px: f32, py: f32, cx: f32, height: f32) -> f32 {
    let half = (height / 2.0 - BAR_HALF_WIDTH).max(0.0);
    let dy = ((py - 14.0).abs() - half).max(0.0);
    let d = ((px - cx).powi(2) + dy.powi(2)).sqrt();
    (BAR_HALF_WIDTH + 0.5 - d).clamp(0.0, 1.0)
}

fn circle_alpha(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (r + 0.5 - ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()).clamp(0.0, 1.0)
}

pub fn for_state(state: BridgeState) -> Image<'static> {
    let bars: Rgb = if state == BridgeState::Stopped {
        [0x9a, 0x9a, 0x9a]
    } else {
        [0xff, 0xff, 0xff]
    };
    let dot = dot_color(state);
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut a = BARS
                .iter()
                .map(|&(cx, h)| bar_alpha(px, py, cx, h))
                .fold(0.0, f32::max);
            let mut color = bars;
            if let Some(c) = dot {
                // Transparent ring around the dot so it reads on any taskbar.
                let ring = circle_alpha(px, py, 25.5, 25.5, 7.0);
                a *= 1.0 - ring;
                let d = circle_alpha(px, py, 25.5, 25.5, 5.5);
                if d > 0.0 {
                    color = c;
                    a = d;
                }
            }
            let i = ((y * SIZE + x) * 4) as usize;
            rgba[i..i + 3].copy_from_slice(&color);
            rgba[i + 3] = (a * 255.0).round() as u8;
        }
    }
    Image::new_owned(rgba, SIZE, SIZE)
}
