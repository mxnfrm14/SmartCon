# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

SmartCon: ESP32 firmware (ESP-IDF C, Bluedroid Classic BT: HFP client + A2DP sink) bridges an iPhone to a Windows PC over USB-UART (CP210x, 921600 8N1). The PC side (`pc/`) is a Python tray app that plays audio, sends the mic back and manages pairing. Project status and protocol spec: `ETAT_DU_PROJET.md`.

## Language
Existing docs/comments are in French. Write all NEW code comments, docs and commit messages in English; don't translate existing French text unless asked.

## Firmware (`main/`)
- ESP-IDF **6.1** at `C:\esp\v6.1\esp-idf`; run `idf.py` from an IDF-initialized shell. Target `esp32`.
- Always pass the build dir: `idf.py -B build_audio_pc build` / `... -p COM3 flash` / `... -p COM3 monitor`.
- `sdkconfig` is gitignored — persistent config changes go in `sdkconfig.defaults`. `sdkconfig.ci.*` are leftovers from the Espressif example.
- `main/CMakeLists.txt` uses `-Wl,--wrap=bta_dm_co_io_req` / `--wrap=BTA_DmConfirm` (in `pairing_security.c`) to block Just Works auto-confirm. These hook Bluedroid internals: any ESP-IDF upgrade requires re-checking the wrapped signatures.
- Audio callbacks must never block: read atomics only, no command/NVS locks (enforced by `pc/test_pairing_adapter.py`).
- **Flashing:** allowed, but tell the user before flashing. The COM port is exclusive — the tray app, `listen.py` and any monitor must be closed first. Use `/flash`.

## Serial protocol
Defined twice: `main/audio_serial.c` (+ `phone_manager.c` control) and `pc/listen.py` / `pc/phone_control.py`. Always change both sides together and update ETAT_DU_PROJET.md §8. See the `serial-protocol` skill.

## PC app (`pc/`)
- venv: `.venv-audio` — use `.\.venv-audio\Scripts\python.exe` (deps: `pc\requirements-desktop.txt`; `sounddevice` pinned to 0.5.6 on purpose).
- Tests (unittest, not pytest): `.\.venv-audio\Scripts\python.exe -m unittest discover -s pc -v`
  - `test_pairing_adapter.py` needs `build_audio_pc/compile_commands.json` (build firmware first).
  - `test_firmware_policy.py` needs host clang+lld via `SMARTCON_CLANG`, otherwise skipped.
  - Real WASAPI test is opt-in: `SMARTCON_TEST_AUDIO=1`.
- Lint (dev deps in `pc\requirements-dev.txt`, config `ruff.toml`, lint only — don't mass-reformat): `.\.venv-audio\Scripts\python.exe -m ruff check`
- Exe: `powershell -ExecutionPolicy Bypass -File .\pc\build_windows.ps1` → `dist\SmartCon\SmartCon.exe`.
- The Python app is in maintenance mode but must keep working until the Rust app replaces it (it is the fallback). Keep Python changes minimal.

## Rust/Tauri migration
- Source of truth: `docs/PROJECT_BRIEF.md` (owner's brief, French), then `docs/MIGRATION_PLAN.md`, `docs/ARCHITECTURE_AUDIT.md`, `docs/BASELINE.md`. `PLAN_MIGRATION_RUST_TAURI.md` is superseded — ignore it.
- Work on `feature/rust-tauri-migration`. Never commit or push without explicit approval. Don't delete or move existing files.
- Proceed phase by phase; each phase needs the owner's approval before the next.
- Python and Rust apps must never run at the same time: the Rust app uses the same mutex `Local\SmartConTray` and the same `HKCU\...\Run\SmartCon` value.
- No audio through JavaScript; no COM/VID/PID in the main popup; don't invent features absent from the current code (check the audit's feature inventory).
- Desktop app lives in `desktop/` (pnpm + Cargo workspace: `engine/` = crate `smartcon-engine`, `src-tauri/` = crate `smartcon`). Rust is on D: (`RUSTUP_HOME=D:\dev\rustup`, `CARGO_HOME=D:\dev\cargo`); build output goes to `D:\dev\cargo-target\smartcon` via the gitignored `desktop/.cargo/config.toml` (C: is short on space).
  - From `desktop/`: `cargo test -p smartcon-engine` (single test: `cargo test -p smartcon-engine <name_filter>`), `cargo clippy --workspace --all-targets -- -D warnings`, `pnpm check`, `pnpm tauri dev`, `pnpm tauri build`.
  - Build needs FFmpeg (SBC decoding via `ffmpeg-sys-next`/bindgen): `FFMPEG_DIR` (BtbN 9.0 LGPL-shared build) and `LIBCLANG_PATH` are set in the `[env]` of `desktop/.cargo/config.toml`; `engine/build.rs` copies the avcodec/avutil/swresample DLLs next to the binaries. Never switch to a GPL FFmpeg build (a test asserts the LGPL license). The `[profile.*.package.bindgen] opt-level = 2` entries in `desktop/Cargo.toml` prevent a build-script stack overflow — keep them.
  - Architecture: `smartcon-engine` has no Tauri dependency. `Engine` runs a worker thread driving either `bridge` (real ESP32: `transport` serial link + `protocol` framing + `phones` + `audio/` WASAPI render/capture, SBC decode, ducking) or `simulator`, and publishes `Snapshot`s. `src-tauri` is a thin shell (tray, popup window, autostart, single-instance, settings) that forwards commands to the engine and emits snapshots to the `popup` window; the Svelte UI (`desktop/src`, strings in `src/i18n/en.json`) talks to it only via `src/services/ipc.ts`.
  - Env vars: `SMARTCON_SIM=1` uses the simulator (`=error` makes Start fail); `SMARTCON_POPUP=hide` hides instead of destroying the popup; `SMARTCON_ALLOW_AUTOSTART=1` lets debug builds write the Run key; `SMARTCON_TEST_AUDIO=1` / `SMARTCON_SBC_VECTORS=<dir>` enable opt-in ignored tests (`cargo test -p smartcon-engine -- --ignored`). Debug builds use `%APPDATA%\SmartCon-dev` settings.
  - Phase progress, decisions and validation notes are logged per phase in `docs/MIGRATION_PLAN.md` — read the current phase there before starting work.
- Measure RAM/CPU with `tools\measure-process.ps1` (includes child processes, i.e. WebView2).

## PC app UX target: tray-only
SmartCon is a **tray app**, not a windowed application: no main window, no taskbar button, it lives only in the Windows notification area. Visual reference: `concept.png`.
- Left-clicking the tray icon opens a **flyout panel** anchored above the icon (bottom-right), Windows 11 dark style, rounded corners, no window chrome; it hides when it loses focus (the bridge keeps running).
- In Tauri: `decorations: false`, `skipTaskbar: true`, `alwaysOnTop: true`, `visible: false` at startup, position computed from the tray icon rect, hide on blur.
- Main panel (from `concept.png`): connection status (state, phone name, audio active, signal) + iPhone ↔ Bluetooth ↔ PC diagram; audio output and microphone pickers; toggles for start with Windows, start bridge automatically, Windows ducking during calls; buttons Start / Stop / Record / Hide; "More settings…" link.
- "More settings" slides to an **Advanced settings** sub-panel: Authorized phones, Audio devices, Preferences, About.
- UI language: **English first** (the concept's French labels are translated). Build it i18n-ready — all user-facing strings in locale files (`en` only for now), none hard-coded in components — since more languages will come later.
