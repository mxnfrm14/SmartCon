//! SmartCon engine: bridge state model, settings, logging, the ESP32 serial
//! protocol and link, phone management, and a simulator for UI work.
//!
//! This crate has no Tauri dependency so it can be unit-tested on its own
//! (`cargo test -p smartcon-engine`). The Tauri shell only forwards commands
//! to [`Engine`] and snapshots back to the UI.

pub mod audio;
pub mod diagnostics;
pub mod dsp;
pub mod engine;
pub mod logging;
pub mod bridge;
pub mod model;
pub mod phones;
pub mod protocol;
pub mod settings;
pub mod simulator;
pub mod transport;

pub use engine::{Engine, Mode};
pub use model::{AudioOptions, BridgeState, DuckingState, EngineError, ErrorKind, Pending, Phone, PhoneCommand, PhoneError, Snapshot};
