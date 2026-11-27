# SmartCon — Migration plan: Python → Rust + Tauri 2 + Svelte

Target and rules: `docs/PROJECT_BRIEF.md`. Findings this plan builds on: `docs/ARCHITECTURE_AUDIT.md`. Popup design: `concept.png`.
Supersedes `PLAN_MIGRATION_RUST_TAURI.md`.

## Ground rules

- Work on `feature/rust-tauri-migration`; never commit or push without the owner's explicit approval.
- The Python app (`pc/`) stays untouched and working until the switch criteria (brief §10) are met; it is the fallback.
- **Never run the Python and Rust apps at the same time.** The Rust app takes the same named mutex `Local\SmartConTray` and the same autostart value `HKCU\...\Run\SmartCon`.
- Firmware and protocol are unchanged unless a change is explicitly approved; any protocol change stays backward compatible with the Python app (optional fields only under `v:1`).
- No audio data through JavaScript. No technical details (COM, VID/PID) in the main popup.
- Each phase ends with its validation; the next phase starts only after the owner approves.

## Phase 0 — Prerequisites (before Phase 2) ✅ 2026-11-27

Installed (C: has little free space, so everything possible is on D:): Rust 1.100.0 stable MSVC (`RUSTUP_HOME=D:\dev\rustup`, `CARGO_HOME=D:\dev\cargo`, user env vars + PATH); VS 2022 Build Tools MSVC 14.44 in `D:\dev\VS\BuildTools`, Windows SDK 10.0.22621 in `D:\Windows Kits\10`. Phase 2 must put Cargo build output on D: (`target-dir` in `desktop/.cargo/config.toml`, e.g. `D:\dev\cargo-target\smartcon`).


- Install rustup (stable, `x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (C++ workload + Windows 11 SDK). Node 24 / pnpm and WebView2 are already present.
- Decide the open questions in `ARCHITECTURE_AUDIT.md` §11.
- **Done when:** `cargo --version`, `rustc --version` and a hello-world `cargo build` work.

## Phase 1 — Audit and baseline ✅ (this delivery)

- `docs/ARCHITECTURE_AUDIT.md`, `docs/BASELINE.md`, this plan, `tools/measure-process.ps1`.
- Idle baseline measured. **Remaining:** rebuild the Python exe and run the hardware scenarios in `BASELINE.md` (needs the iPhone).

## Phase 2 — Foundations: Tauri shell, tray, popup with simulated data

Steps:
1. Scaffold `desktop/` (Vite + Svelte + TypeScript, Tauri 2), workspace with `engine/` (no Tauri dependency) and `src-tauri/`.
2. `engine`: state model (`Stopped / Connecting / ConnectedIdle / CallActive / MediaActive / Error`), settings load/save (reads the existing `settings.json`, writes `version: 2` while keeping the legacy keys), `tracing` logs with rotation in `%LOCALAPPDATA%\SmartCon\Logs`, and a **simulator** that cycles through the states and phone/pairing scenarios.
3. `src-tauri`: single instance (Tauri plugin + legacy mutex), tray icon with state icons and context menu (Open, Start, Stop, Quit), popup window (frameless, transparent, no taskbar, always on top, positioned above the tray icon, hidden on focus loss), IPC commands and coalesced state events.
4. Frontend: main panel and advanced panel from `concept.png`, **in English**, i18n-ready from day one (all strings in `src/i18n/en.json`, a `t()` helper, no hard-coded text; tray menu strings from a Rust locale table), driven only by engine events. Signal bars and "About" per the decisions on the open questions.
5. Autostart (`--startup` starts hidden) — disabled by default in dev builds so it never replaces the Python entry by accident.
6. Measure popup **hide** vs **destroy/recreate** (RAM incl. WebView2, reopen latency) and record the choice in `BASELINE.md`.

Progress (2026-11-27): steps 1–5 implemented in `desktop/` (engine tests 9/9, clippy `-D warnings` clean, `pnpm check` clean, release build + NSIS installer 1.39 MB). Legacy mutex verified against the running Python app (Rust app refuses to start). Dev builds use `%APPDATA%\SmartCon-dev\settings.json` (seeded once from the real file) so development never rewrites the Python settings. First measurement: 442 MB working set / 2.5 % CPU with the popup animation running while hidden → animations now paused on blur. Step 6 done: popup **destroyed** on hide + WebView2 `--disable-gpu` → idle ~30 MB / 0 % CPU, open ~250–320 ms; 50/50 open/close cycles (details and one open issue in `BASELINE.md`). Quit (no process left) and right-click menu checked manually by the owner (2026-11-27): Phase 2 validated.

Validation: `pnpm tauri build` in release mode; start, open/close popup 50×, right-click menu, Quit leaves no process; works with no ESP32 plugged in; engine unit tests run with `cargo test -p smartcon-engine`.

## Phase 3 — Protocol and USB, phone management (first functional milestone)

Steps:
1. `engine::protocol`: frame encoder/decoder, FNV-1a, incremental parser with resync and firmware-log extraction, command frames, status JSON validation — **ported test-for-test from `pc/test_protocol.py` and `pc/test_phone_control.py`** (same vectors, including fragmented, corrupted and interleaved frames).
2. `engine::transport`: `serialport`, DTR/RTS low, 0.1 s read timeout, 0.2 s write timeout, partial-write detection, clean close; serial I/O thread; status poll every 2 s; command queue bounded (32).
3. Port selection: saved port, plus detection of CP210x `10C4:EA60` if approved.
4. `engine::phones`: phone list, selection, pairing countdown, numeric comparison (approve/reject use the engine's current address + challenge), `force` confirmation during calls, controls disabled after 5 s without a valid status, **cancel pairing on normal close**.
5. UI: Phones view with pairing dialog; firmware messages mapped to i18n keys, raw English text as fallback.
6. Firmware: store `CIND_SIGNAL_STRENGTH` / `CIND_BATTERY_LEVEL` (`bt_app_hf.c`) in atomics, emit optional `signal`/`battery` in the status JSON (`phone_manager.c`), reset on HFP disconnect; update ETAT_DU_PROJET.md §8. UI: signal bars + battery icon next to the phone name.

Progress (2026-11-27): steps 1–6 implemented. `engine::protocol` + `engine::dsp` ported test-for-test (plus a golden test against bytes produced by the Python code), `engine::transport` (DTR/RTS low, Win32 `COMMTIMEOUTS` 100 ms read / 200 ms write, partial writes are errors, `cancel` sent on normal close, queue 32, status poll 2 s), CP210x auto-detection with retry every 2 s (hot-plug and unplug → error → automatic reconnect), `engine::phones` (fresh-status rule, approve/reject bound to the engine's pending challenge, `force` after an in-popup confirmation), `engine::bridge` replacing the simulator by default (`SMARTCON_SIM=1` keeps it). UI: Phones view (use/disconnect/forget/pair/cancel), pairing dialog shown over any page, firmware messages mapped to `fw.*` keys. Firmware: `signal`/`battery` in the status, flashed to COM3 on 2026-11-27. Engine tests 39/39 (plus clippy and `pnpm check` clean); Python tests 47 OK (3 skipped). Hardware validation passed (owner, 2026-11-27): all checks below OK. Audio playback and the real device list are not part of Phase 3 (Phase 5). **Phase 3 validated.**

Validation: Rust protocol tests green; on hardware (Python app quit first): open port **without resetting the ESP32** (check uptime/boot log), list phones, pair a phone end to end, select/disconnect/forget, unplug USB → clean error, Quit releases COM3 (Python app can open it right after).

## Phase 4 — USB and driver diagnostics

Steps: SetupAPI/CfgMgr enumeration of `VID_10C4&PID_EA60` (present, problem code, COM name), port busy vs open failure, cable/no device; Diagnostics view (advanced only) with copyable report and "open logs folder". Driver installation flow (official Silicon Labs CP210x driver, provenance and redistribution check, explicit confirmation, elevation only for that step) — designed here, implemented only if the owner approves.

Progress (2026-11-27): `engine::diagnostics` scans every USB devnode with SetupAPI (`DIGCF_ALLCLASSES`, present or remembered), keeps the CP210x ones (problem code via `CM_Get_DevNode_Status`, `PortName`, friendly name, service, driver provider/version) and counts devices that failed enumeration (`DEVICE_DESCRIPTOR_FAILURE`, `VID_0000&PID_0002`). `classify` gives one verdict: in use by SmartCon / port available / port busy / open failed / no port / driver disabled (code 22) / driver error (other codes) / driver missing (codes 1, 18, 28) / connection problem / not detected. Driver verdicts only for a present device (unit-tested). The test open runs on the engine thread (no race with the bridge) and uses the same DTR/RTS-low open (no ESP32 reset). The bridge now reports `driverProblem` / `connectionProblem` instead of "not found" when Windows says so. UI: Advanced › Diagnostics (verdict, details, copy report, open logs folder, Device Manager, driver action); the report has no phone names or addresses. Live scan on the dev PC: CP210x on COM3, Silicon Labs 6.7.0.0, `PortBusy` while another SmartCon held the port. Engine tests 46/46 (+1 opt-in `live_scan`), clippy and `pnpm check` clean.

Driver flow (implemented, inactive until the package is bundled): offered only for `driverMissing`. If `drivers/cp210x/silabser.inf` is in the app resources → in-popup confirmation → `pnputil /add-driver … /install` started through a UAC prompt (only that process is elevated) → outcome (installed / reboot required / not applied / cancelled / failed + code) kept in the app and shown when the popup reopens (the UAC prompt closes the popup). Without the package → confirmation → official Silicon Labs page in the browser (URL fixed in Rust). Windows enforces the driver signature. **Pending (owner):** Silicon Labs redistribution terms, then bundle the package in Phase 6.

Hardware checks (owner, 2026-11-27), all OK: unplugged → `NotDetected { seen_before: true }` (no driver verdict); port held by another process (pyserial script; the Python app can't run alongside, same mutex) → `PortBusy`, bridge error `portBusy`, automatic reconnect once released; device disabled in Device Manager → `DriverDisabled` (code 22; stop the bridge first, otherwise Windows asks for a reboot); bridge running → `InUseBySmartCon`; copied report complete.

Validation: each case reproduced on purpose (unplugged, port held by another app, driver disabled in Device Manager); never "missing driver" when no device is present.

## Phase 5 — Audio engine (most sensitive)

Steps, each validated on hardware before the next:
0. **Spikes first:** (a) WASAPI render with Media category + `SetDuckingPreference`, and the silent Communications session with a fresh GUID — reproduce `pc/test_windows_ducking.py` (DUCK → UNDUCK) natively; (b) FFmpeg SBC decoding from Rust on Windows (build, DLLs, LGPL notices, installer size). Decide WASAPI-direct vs CPAL and FFmpeg packaging from these results.
1. Call voice playback 8/16 kHz (same zero-order-hold upsampling as Python, bit-exact against Python vectors).
2. Mic capture → decimation → `PBMIC01!`, gated on call audio < 300 ms, queue 5, drop > 100 ms.
3. Incremental SBC decode 44.1/48 kHz → 48 kHz stereo.
4. Media playback through the same render path.
5. Transitions: clear buffer + decoder reset on rate change, > 300 ms gap, sequence gap, decode error; 200 ms buffer cap.
6. Ducking controller (ready && hfp && call, status < 5 s old).
7. Remaining options: listen-only, device selection (endpoint IDs), Windows Communications settings shortcut.

Real-time rules: preallocated SPSC ring buffers, no allocation/locking/logging in render and capture callbacks, COM MTA on audio threads.

Validation: brief §7 Phase 5 list (incoming/outgoing calls, mic, stereo, music → call → music, BT disconnect, USB unplug, reconnect, ≥ 1 h session) plus: counters (loss, invalid, SBC errors, underruns, overruns) comparable to Python; other apps' volume restored after hangup; same `BASELINE.md` scenarios measured.

## Phase 6 — Settings migration, distribution, switch

Steps: versioned settings migration (device labels → endpoint IDs, ask on ambiguity); autostart switch from the Python exe to the Rust exe (same `SmartCon` Run value, never both); NSIS installer with WebView2 strategy (bootstrapper online; decide offline/fixed runtime); portable ZIP (document autostart limitation: the entry points to wherever the ZIP was extracted); clean-machine test (no Python, Rust, Node, dev tools).

Switch criteria: brief §10, all checked and recorded in `docs/VALIDATION.md`. Python stays in the repo as fallback until then.

## Decisions log

| Date | Decision | Source |
|---|---|---|
| 2026-11-24 | Tray-only app, popup per `concept.png`; old Python window design not to be reproduced | Owner |
| 2026-11-24 | Rust + Tauri 2 + Svelte + TS; no C#/WPF; `PLAN_MIGRATION_RUST_TAURI.md` superseded | `PROJECT_BRIEF.md` |
| 2026-11-24 | "Enregistrer" in the concept = existing *save settings* action (not audio recording) | Audit (`tray_app.py:138,210`) |
| 2026-11-24 | UI starts in English (concept labels translated); i18n-ready for more languages later | Owner |
| 2026-11-27 | Q1: show HFP signal (0–5) and phone battery (0–5) in the popup. Firmware adds optional `signal`/`battery` fields to the `v:1` status (absent when HFP is down); Python validator ignores unknown keys, so it stays compatible. Done in Phase 3 | Owner |
| 2026-11-27 | Q2: every setting is saved as soon as it changes; no Save button | Owner |
| 2026-11-27 | Q3: workspace with a separate `engine` crate (no Tauri dependency) | Owner delegated to best practice |
| 2026-11-27 | Q4: auto-detect the CP210x (`10C4:EA60`) including hot-plug; COM port shown only in diagnostics | Owner |
| 2026-11-27 | Primary UI colour = the user's Windows accent colour (`AccentPalette` light 2, else `AccentColor`, else default blue), re-read each time the popup opens | Owner |
| 2026-11-27 | Workspace `rust-version` = installed toolchain (1.100) so the MSRV-aware resolver picks Tauri crates matching the npm packages | Phase 2 |
| 2026-11-27 | Installer ships the CP210x driver (Phase 4/6 driver flow approved; redistribution check still required) | Owner |
