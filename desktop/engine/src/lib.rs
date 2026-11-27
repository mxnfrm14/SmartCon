//! SmartCon engine: bridge state model, settings, logging and, for Phase 2,
//! a simulator standing in for the ESP32.
//!
//! This crate has no Tauri dependency so it can be unit-tested on its own
//! (`cargo test -p smartcon-engine`). The Tauri shell only forwards commands
//! to [`Engine`] and snapshots back to the UI.

pub mod engine;
pub mod logging;
pub mod model;
pub mod settings;
pub mod simulator;

pub use engine::Engine;
pub use model::{BridgeState, EngineError, ErrorKind, Pending, Phone, PhoneCommand, Snapshot};
