//! Copies the FFmpeg runtime DLLs (SBC decoding, `src/audio/sbc.rs`) next to
//! every binary Cargo builds for this profile, so tests, examples and the
//! Tauri exe (`pnpm tauri dev`, `cargo build -p smartcon`) start without
//! touching PATH.
//!
//! Needs `FFMPEG_DIR` (the BtbN `lgpl-shared` build root, also used by
//! `ffmpeg-sys-next` to link) and `LIBCLANG_PATH` (bindgen); both are set in
//! the local `desktop/.cargo/config.toml` `[env]` (see docs/MIGRATION_PLAN.md).

use std::path::{Path, PathBuf};

/// avcodec depends on avutil and swresample; swresample on avutil. Nothing
/// else outside Windows system DLLs (checked with `dumpbin /dependents`).
const DLLS: &[&str] = &["avcodec-63.dll", "avutil-61.dll", "swresample-7.dll"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let Ok(ffmpeg) = std::env::var("FFMPEG_DIR") else {
        println!("cargo:warning=FFMPEG_DIR is not set: FFmpeg DLLs not copied (see docs/MIGRATION_PLAN.md, Phase 5)");
        return;
    };
    let bin = Path::new(&ffmpeg).join("bin");
    let Some(profile) = profile_dir() else {
        println!("cargo:warning=cannot locate the target profile directory: FFmpeg DLLs not copied");
        return;
    };
    for dir in [profile.clone(), profile.join("deps"), profile.join("examples")] {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        for dll in DLLS {
            let source = bin.join(dll);
            let target = dir.join(dll);
            println!("cargo:rerun-if-changed={}", source.display());
            // Re-run if a copy is deleted (e.g. a partial clean).
            println!("cargo:rerun-if-changed={}", target.display());
            if !source.is_file() {
                println!("cargo:warning=missing {}", source.display());
                continue;
            }
            if !same_file(&source, &target)
                && let Err(e) = std::fs::copy(&source, &target)
            {
                // A running exe locks its DLLs; an older identical copy is fine.
                println!("cargo:warning=cannot copy {} to {}: {e}", source.display(), dir.display());
            }
        }
    }
}

/// `<target-dir>/<profile>` (or `<target-dir>/<triple>/<profile>`): the
/// parent of the `build` directory that contains `OUT_DIR`.
fn profile_dir() -> Option<PathBuf> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR")?);
    out.ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() == b.modified().ok(),
        _ => false,
    }
}
