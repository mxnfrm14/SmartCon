//! `tracing` setup: daily rolling files in `%LOCALAPPDATA%\SmartCon\Logs`, 7 kept.
//! Never log audio payloads.

use std::path::PathBuf;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("SmartCon").join("Logs")
}

/// Installs the global subscriber. Keep the guard alive until exit so
/// buffered lines are flushed. `RUST_LOG` overrides the default level.
pub fn init(dir: PathBuf) -> Option<WorkerGuard> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("smartcon")
        .filename_suffix("log")
        .max_log_files(7)
        .build(&dir);
    let (file_layer, guard) = match file {
        Ok(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            (
                Some(fmt::layer().with_writer(writer).with_ansi(false)),
                Some(guard),
            )
        }
        Err(err) => {
            eprintln!("cannot open log directory {}: {err}", dir.display());
            (None, None)
        }
    };
    let console = cfg!(debug_assertions).then(fmt::layer);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(console)
        .try_init();
    guard
}
