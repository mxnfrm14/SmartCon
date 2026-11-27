# SmartCon — Architecture audit (Phase 1)

**Date:** 2026-11-24 · **Branch:** `feature/rust-tauri-migration` · **Audited commit:** `b15ef6f` (main)
**Scope:** every claim below was checked in the source. "Verified in code" means the behaviour is implemented; it does **not** mean it was validated on hardware. Hardware validation status comes from `ETAT_DU_PROJET.md` and is quoted as such.

Reference documents: `docs/PROJECT_BRIEF.md` (target), `concept.png` (popup design), `ETAT_DU_PROJET.md` (history and hardware results). `PLAN_MIGRATION_RUST_TAURI.md` is superseded by the brief and was not used.

---

## 1. System overview

```text
iPhone ──BT Classic──► ESP32 (ESP-IDF 6.1, Bluedroid)                 PC (Windows)
        HFP voice ◄──►  bt_app_hf.c ──┐                                 pc/tray_app.py  (Tk window + pystray icon)
        A2DP SBC ───►  bt_app_media.c ├─► audio_serial.c ◄─UART0 921600─►  pc/listen.py    (bridge worker thread)
                        phone_manager.c (policy, NVS, status JSON)            pc/phone_control.py (commands, status validation)
                        pairing_security.c (--wrap hooks)                     pc/windows_audio.py (WASAPI ducking adapter)
```

- Transport: CP210x USB-UART (`VID_10C4&PID_EA60`, currently `COM3`, status OK on this PC), 921600 8N1, shared with ESP text logs.
- One PC process owns the port; the firmware is the authority for phones, bonds and the active phone.

## 2. Serial protocol — as implemented

Compared against `ETAT_DU_PROJET.md` §8: **the description matches the code.** Details the doc does not state are marked ★.

| Item | Implementation |
|---|---|
| Header | `magic[8] | len u16 | rate u16 | seq u32 | fnv1a u32`, little-endian, payload 1–1024 B (`main/audio_serial.c:14-22`, `pc/listen.py:25-62`) |
| Checksum | FNV-1a 32 over bytes 8..15 (len, rate, seq) + payload; magic not covered |
| `PBAUD01!` ESP→PC | mono s16 PCM, rate 8000 (CVSD) or 16000 (mSBC), even length |
| `PBMIC01!` PC→ESP | mono s16 PCM; ESP accepts it **only if `rate == current call rate`** (`audio_serial.c:79`) |
| `PBSBC01!` ESP→PC | raw SBC, rate 0, may split SBC frames across packets; ★ **dropped on the ESP while a voice link is active** (`audio_serial.c:108,177-179`) |
| `PBCTL01!` PC→ESP | 12-byte command `opcode u8, force u8, addr[6], challenge u32 LE`; opcodes 1–8 = status, pair, cancel, approve, reject, select, disconnect, forget (`phone_manager.c:173-244`) |
| `PBCTL01!` ESP→PC | JSON status `v:1` ≤ 1024 B (`phone_manager.c:134-170`) |
| Sequence | ★ PBAUD and PBSBC share one counter on the ESP; PBMIC has its own PC-side counter; control seq = 0 |
| Status push | ★ Firmware pushes a status after **every** state change **and once per second** (`phone_manager.c:416-465`). Control queue depth is 1 with overwrite (`audio_serial.c:125,151`): only the latest status is ever sent. |
| Status poll | PC additionally sends `status` every 2 s (`listen.py:407`) |
| Command ack | ★ No explicit ack. Malformed commands are silently ignored; the result is visible only through `message` in the next status. |
| Resync | Both sides scan for magic and drop 1 byte on bad header/checksum. PC keeps the last 7 bytes when no magic is found. |

Status JSON fields (validated in `pc/phone_control.py:23-55`): `v`, `ready`, `selected`, `hfp`, `a2dp`, `call`, `pairing` (seconds 0–60), `message`, `phones[{address,name}]` (≤ 6), optional `pending{address,number,challenge,confirmed}`.

- ★ `call` = call active **or** call setup (ringing/dialing) **or** HFP voice link (e.g. Siri) (`phone_manager.c:147`).
- ★ `message` is **English free text** produced by the firmware (e.g. "Calls and media connected"); the Python UI shows it verbatim. The new UI starts in English, but because it must support other languages later, firmware messages go through a known-message → i18n-key mapping, with the raw text as fallback.
- ★ There is **no** "media playing", signal strength, battery or RSSI field. The firmware receives HFP signal-strength and battery indicators but only **logs** them (`main/bt_app_hf.c:382,389`).
- ★ Unknown JSON fields are ignored by the Python validator, so an **optional** new field can be added under `v:1` without breaking the current app.

## 3. Audio paths — as implemented

| Path | Format on the wire | PC processing | Output |
|---|---|---|---|
| Call voice ESP→PC | s16 mono 8 / 16 kHz | Zero-order-hold upsampling (sample repeated) and mono duplicated to stereo (`listen.py:111-114`) | 48 kHz s16 stereo, 960-frame blocks (20 ms) |
| Mic PC→ESP | capture 48 kHz mono (fallback stereo) | Group-average decimation to 8/16 kHz, gain (fixed 1.0 in the tray app) (`listen.py:117-128`) | `PBMIC01!` |
| Media ESP→PC | SBC 44.1/48 kHz stereo | PyAV incremental SBC parser + resampler to 48 kHz s16 stereo (`listen.py:87-108`) | same output stream |

Buffering and gating (reference values to preserve initially):

- Single playback FIFO capped at **38 400 B = 200 ms** (drop oldest, counts an overrun) (`listen.py:460`).
- FIFO cleared and SBC decoder recreated on a **transition**: rate change (call ↔ media) or > 300 ms without packets; decoder also reset on any sequence gap or decode error (`listen.py:432-454`).
- Mic is sent **only if call audio was received in the last 300 ms** (`listen.py:333`); mic queue 5 blocks; blocks older than 100 ms are dropped at send time (`listen.py:351`).
- ESP mic buffer: 200 ms logical cap; data older than 200 ms discarded; silence when empty.
- ★ The output stream is **always open while the bridge runs**, playing silence when idle. The baseline log shows ~50 underruns/s when idle (expected, it counts silent callbacks). It costs CPU at idle and matters for the RAM/CPU comparison.
- Status text logic: "Appel en cours" / "Lecture média" if a packet arrived in the last 0.5 s, otherwise "Connecté au pont — en attente audio" (`listen.py:466`).

No echo cancellation, no clock-drift compensation, no AVRCP, no call control (answer/hang up) — matches `ETAT_DU_PROJET.md` §15.

## 4. Windows-specific behaviour (must be reproduced)

| Behaviour | Where | Notes for Rust |
|---|---|---|
| DTR and RTS forced low **before** opening the port, to avoid the ESP32 auto-reset | `listen.py:361-365` | `serialport` crate: open, then set DTR/RTS. Opening may still pulse the lines with some drivers → verify on hardware (brief Phase 3). |
| COM initialised as **MTA on the audio worker** | `windows_audio.py:9-34` | Natural in Rust: `CoInitializeEx(COINIT_MULTITHREADED)` on the audio thread. |
| Playback session category **Media** (via a private sounddevice field, pinned to 0.5.6) | `windows_audio.py:52-62` | `IAudioClient2::SetClientProperties` with `AudioCategory_Media` — public API in `windows-rs`. |
| Own playback session opts out of ducking: `IAudioSessionControl2::SetDuckingPreference(TRUE)` | `windows_audio.py:86-108` | Same call through `windows-rs`. |
| During a call, a **separate silent WASAPI render client** with category Communications and a **fresh session GUID per call** triggers Windows ducking of other apps; destroyed at hangup or when status is > 5 s old | `windows_audio.py:116-189`, `listen.py:215-245` | Reproduce exactly. Reusing the playback session GUID caused the "stays ducked after hangup" bug fixed in §6.9. |
| Ducking needs a WASAPI output; "Windows default" resolves to the WASAPI default endpoint | `windows_audio.py:37-49` | In Rust everything is WASAPI; resolve the default endpoint for role eConsole/eMultimedia. |
| Button "Réglages Windows : Communications" runs `control.exe mmsys.cpl,,3` | `tray_app.py:229-234` | Keep as an advanced action. |
| Single instance: named mutex `Local\SmartConTray` | `tray_app.py:405-415` | **Rust app must take the same mutex** so Python and Rust can never run together and fight over COM3. |
| Autostart: `HKCU\...\Run` value **`SmartCon`** = exe path + `--startup` (window hidden) | `tray_app.py:44-66` | Reuse the same value name so migration replaces it instead of adding a second entry. |
| Settings `%APPDATA%\SmartCon\settings.json`, atomic write via `.tmp` + replace | `tray_app.py:24-41` | Keep path; add `version`. |
| Log `%APPDATA%\SmartCon\app.log`, rotating 2 MB × 3; stdout (stats every 5 s) and ESP `I/W/E` lines redirected into it | `tray_app.py:416-426`, `listen.py:65-79` | Brief moves logs to `%LOCALAPPDATA%\SmartCon\Logs`. Never log audio payloads. |

## 5. Settings inventory

`%APPDATA%\SmartCon\settings.json` on this PC (no `version` key):

| Key | Type / current value | Meaning | Migration note |
|---|---|---|---|
| `port` | `"COM3"` | serial port | keep; Rust can also auto-detect `10C4:EA60` |
| `output` | `"Périphérique Windows par défaut"` | **label** `"<name> [<host API>]"`, `" (<index>)"` suffix on duplicates | not an index, not an endpoint ID → map by name to a WASAPI endpoint ID; ask the user again if ambiguous |
| `microphone` | same as output | same | same |
| `no_mic` | `false` | listen-only | keep |
| `auto_bridge` | `true` | start bridge when the app starts | keep |
| `windows_ducking` | `true` | communications session during calls | keep |
| *(registry)* | `HKCU\...\Run\SmartCon` | start with Windows | not in JSON |

Authorized phones are **not** stored on the PC: they live in ESP32 NVS (`smartcon/roster`, up to 6, plus the selected phone). Nothing to migrate for them on the PC side.

## 6. Feature inventory

Legend: ✅ implemented (verified in code) · 🟡 implemented, hardware validation incomplete (per `ETAT_DU_PROJET.md` §1/§13) · ❌ not implemented.

### 6.1 Tray and application lifecycle (`pc/tray_app.py`)

| Feature | Status | Detail |
|---|---|---|
| Tray icon with state colour (grey stopped, green running, red error) and tooltip | ✅ | `set_status`, 64 px drawn phone icon |
| Tray menu: status line, Open settings (default action), Start, Stop, Quit | ✅ | pystray menu |
| Window close / "Masquer" hides; "Quitter" stops worker then exits | ✅ | `WM_DELETE_WINDOW → withdraw` |
| Start hidden with `--startup`; auto-start bridge if `auto_bridge` | ✅ | |
| Single instance | ✅ | mutex + message box |
| Cancel pairing when the bridge closes normally | ✅ | `listen.py:369-374` |
| Phone controls disabled after 5 s without a valid status | ✅ | `control_available`, `tray_app.py:324-327` |
| Settings saved on Start or "Enregistrer" | ✅ | "Enregistrer" = **save settings** (not recording) |
| USB unplug recovery | ❌ | bridge stops with an error; manual restart |
| Device hot-plug refresh | ✅ (manual) | "Actualiser" re-initialises PortAudio; disabled while running |
| Mic gain in UI | ❌ | CLI `--mic-gain` only |
| Log viewer / diagnostics in UI | ❌ | file only |
| USB / driver diagnostics | ❌ | only lists COM ports |

### 6.2 Phone management (firmware + UI)

| Feature | Status | Detail |
|---|---|---|
| Up to 6 authorized phones, one active | ✅ / 🟡 | switching between two phones not yet tested |
| Pairing locked by default; 60 s window; not discoverable outside it | ✅ / 🟡 | |
| Numeric comparison shown on PC, approve/reject bound to address + challenge | ✅ | validated with the user's iPhone |
| Just Works / PIN / passkey refused | ✅ | `pairing_security.c` (`--wrap`, ESP-IDF 6.1 only) |
| Select, disconnect, forget (forget asks confirmation) | ✅ | |
| Confirmation before an action that interrupts a call (`force` flag) | ✅ | PC asks, firmware enforces |
| Phone name | ✅ | from Bluetooth auth event, ≤ 48 bytes, label only |

### 6.3 Audio

| Feature | Status |
|---|---|
| Call voice iPhone → PC (CVSD 8 kHz / mSBC 16 kHz) | 🟡 reported working; quality and long calls not recorded |
| Mic PC → iPhone | 🟡 confirmed by user 2026-10-20 |
| Stereo media (SBC) | 🟡 short test OK (2 000+ packets, 0 loss) |
| Music → call → music | 🟡 logic fixed; full cycle with mic to formalise |
| Ducking of other apps during calls | 🟡 DUCK/UNDUCK notifications verified; real call pending |
| Per-app capture (OBS / Discord) | 🟡 by design (playback inside SmartCon process) |
| Listen-only mode (`no_mic`) | ✅ |
| AVRCP (play/pause, metadata, volume) | ❌ |
| Call control (answer / hang up / dial) | ❌ |
| Clock-drift compensation, filtered resampling, AEC | ❌ |

### 6.4 Build and tests

- PyInstaller **onefile** exe → `dist\SmartCon\SmartCon.exe` (2 processes at runtime: bootloader + Python). The installed exe dates from **2026-11-10 19:02**, i.e. **before** commit `f0a4de0` (19:10, ducking feature) — consistent with `ETAT_DU_PROJET.md` §1 saying it must be rebuilt.
- Tests: `python -m unittest discover -s pc` → **47 run, OK, 3 skipped** on 2026-11-24 (firmware C harness: no host clang; two real-WASAPI tests: opt-in `SMARTCON_TEST_AUDIO=1`). These tests encode the protocol and lifecycle behaviour and are the **acceptance oracle** for the Rust port (§9).
- Lint: `ruff check` (added today) → 3 pre-existing findings, none functional.

## 7. Concept (`concept.png`) vs. existing features

| Concept element | Exists today? | Data source / note |
|---|---|---|
| "Connecté · iPhone · Audio actif" | ✅ derivable | `hfp`/`a2dp` + selected phone name + packet flow |
| iPhone ↔ Bluetooth ↔ PC diagram | ✅ derivable | presentation only |
| **Signal bars (top right)** | ❌ **no data** | Not in the protocol. Option: expose the HFP signal indicator (already received by the firmware) as an optional status field — a firmware change, needs approval. Otherwise drop the bars. |
| Sortie audio / Microphone pickers | ✅ | |
| Démarrage avec Windows | ✅ | registry Run |
| Démarrer le pont automatiquement | ✅ | `auto_bridge` |
| Atténuation Windows pendant les appels | ✅ | `windows_ducking` |
| Démarrer / Arrêter | ✅ | |
| Enregistrer | ✅ | saves settings. In a tray popup, saving on change is more usual → decision needed |
| Masquer | ✅ | hides the popup |
| Advanced: Téléphones autorisés | ✅ | incl. pairing + numeric comparison |
| Advanced: Périphériques audio | ✅ | |
| Advanced: Préférences | ✅ partly | `no_mic`, COM port, Windows Communications settings button |
| Advanced: À propos | ❌ (trivial) | version info |
| *Not in concept but existing:* COM port, listen-only, device refresh, Communications settings button, OBS hint, Quit | ✅ | must live in Advanced or in the tray context menu |
| *Required by brief, missing:* logs & USB diagnostics | ❌ | Phase 4 |

## 8. Dependencies and toolchain

| Python (current) | Pinned / observed | Rust replacement candidate |
|---|---|---|
| pyserial 3.5 | `>=3.5,<4` | `serialport` |
| sounddevice 0.5.6 (PortAudio) | **pinned `==0.5.6`** (private-field hack) | `windows` (WASAPI directly) |
| PyAV 17.1 (bundled FFmpeg) | `>=16,<18` | `ffmpeg-next` (needs FFmpeg dev libs + DLLs, LGPL) — see risk R3 |
| pystray 0.19.5 + Pillow | | Tauri 2 `TrayIcon` |
| Tkinter | | Svelte popup in WebView2 |
| PyInstaller 6 | | `tauri build` (NSIS/MSI) + portable ZIP |

This machine (2026-11-24): Node 24.14.1, npm 11.11, pnpm 12.16 ✅ · WebView2 runtime 158 ✅ · **Rust toolchain missing** ❌ · **Visual Studio C++ Build Tools not found** ❌ (required by Rust MSVC target and Tauri).

## 9. Migration risks

| # | Risk | Impact | Mitigation |
|---|---|---|---|
| R1 | Python and Rust apps running together → both open COM3, or a double autostart | lost audio, confusing errors | same mutex `Local\SmartConTray`; same Run value `SmartCon`; never run both |
| R2 | WASAPI ducking behaviour subtly different (session GUID, categories, ducking opt-out) | other apps stay ducked or never duck | port `windows_audio.py` 1:1 first; reuse `test_windows_ducking` scenario as a Rust integration test |
| R3 | FFmpeg in Rust on Windows: dev libs, DLL size, LGPL notices | build complexity, installer size | spike early in Phase 5 (before UI polish); evaluate a minimal LGPL build with only the SBC decoder + swresample; alternative libsbc to compare |
| R4 | DTR/RTS reset on port open differs between pyserial and `serialport` | ESP32 reboots on every connect (loses links) | hardware test in Phase 3 before anything else |
| R5 | Settings store device **labels**, not endpoint IDs | wrong device after migration | name match; on ambiguity, ask for reselection |
| R6 | Firmware `message` strings are English free text | cannot be translated when other UI languages are added | map known messages to i18n keys, raw text as fallback; never parse messages for logic |
| R7 | Status arrives at ≥ 1 Hz with control queue overwrite; no command ack | UI may think a command failed | treat status as source of truth; keep the 5 s freshness rule |
| R8 | WebView2 RAM (often 50–100 MB+ across processes) | Tauri may use **more** RAM than Python (60 MB measured) | measure with all `msedgewebview2` children; compare popup destroy vs hide (brief §3) |
| R9 | Call voice quality depends on the naive resampler | regressions or "improvements" that change behaviour | port the same algorithms first, bit-exact against Python test vectors; improve later as a separate decision |
| R10 | Real-time constraints in audio callbacks | glitches | lock-free SPSC ring buffers, preallocated, no logging/allocation in callbacks |
| R11 | `pairing_security.c` pins ESP-IDF 6.1 | none for this migration | firmware is out of scope; do not upgrade IDF |
| R12 | Missing Rust/MSVC toolchain on the dev PC | Phase 2 blocked | install rustup + VS Build Tools (C++ workload, Windows SDK) first |

## 10. Proposed Tauri architecture

### 10.1 Process and crates

One process (`SmartCon.exe`) + WebView2 child processes. **Recommendation:** a Cargo workspace with the engine as a separate library crate, so it is testable without Tauri (brief §2) and compiles fast in tests:

```text
desktop/
├── package.json, vite.config.ts, svelte.config.js
├── src/                       # Svelte + TS + CSS (popup only)
│   ├── views/        Main.svelte, Advanced.svelte, Phones.svelte, Devices.svelte, Preferences.svelte, Diagnostics.svelte, About.svelte
│   ├── components/   StatusCard, LinkDiagram, DevicePicker, Toggle, ActionBar, PairingDialog
│   ├── stores/       engine.ts (state snapshot from events), settings.ts
│   ├── services/     ipc.ts (typed invoke/listen wrappers), firmwareMessages.ts (firmware message → i18n key)
│   ├── i18n/         en.json (only locale for now), tiny t() helper — no hard-coded UI strings
│   └── styles/       tokens.css (Windows 11 dark, concept.png)
├── engine/                    # crate `smartcon-engine` — NO tauri dependency
│   └── src/ protocol/ transport/ audio/ phones/ settings/ diagnostics/ logging/ lib.rs
└── src-tauri/                 # crate `smartcon` — thin shell
    ├── tauri.conf.json, capabilities/
    └── src/ main.rs  app/ (setup, lifecycle, single instance)  tray/  ipc/ (commands + events)
```

This differs slightly from the brief's layout (engine modules under `src-tauri/src/`). If you prefer the brief's exact layout, the same modules can live there; only the test isolation is weaker.

### 10.2 Engine threads (owned by Rust, independent of the window)

```text
serial-io thread ──► parser ──┬─► call PCM  ─► [SPSC ring] ─► render thread (WASAPI, event-driven, Media category)
                              ├─► SBC bytes ─► decoder thread (FFmpeg) ─► same ring
                              └─► status JSON ─► PhoneState ─► Engine state ─► event to UI (coalesced ≤ 10 Hz)
capture thread (WASAPI) ─► decimate ─► [bounded queue 5] ─► serial writer (gated: call audio < 300 ms)
ducking controller ─ opens/closes silent Communications session from status (ready && hfp && call, < 5 s old)
supervisor ─ start/stop, error → state, (later) USB reconnect
```

### 10.3 State model exposed to the UI

`Stopped | Connecting | ConnectedIdle (waiting audio) | CallActive | MediaActive | Error{kind, message}` plus: phone list, selected phone, `hfp`, `a2dp`, `pairing` countdown, `pending` comparison, devices, settings, `controlsAvailable` (status < 5 s old). The UI derives nothing from audio data.

### 10.4 IPC surface (Tauri commands, validated in Rust)

`get_snapshot`, `start_bridge`, `stop_bridge`, `update_settings(patch)`, `list_devices`, `refresh_devices`, `phone_command{cmd, address?, force?}` (approve/reject take address + challenge from the engine's current `pending`, not from the UI), `open_windows_communications`, `get_diagnostics`, `open_log_folder`, `quit`.
Events: `engine://state` (full snapshot, coalesced), `engine://notice` (transient messages).

### 10.5 Tray and popup

- `TrayIcon`: left click toggles the popup; right click menu = status, Open, Start, Stop, Quit (English; the Rust side also takes its tray strings from a locale table). Icon reflects state (stopped / running / error).
- Popup `WebviewWindow`: `decorations:false`, `transparent:true` (rounded corners), `skipTaskbar:true`, `alwaysOnTop:true`, `resizable:false`, `visible:false`; positioned from the tray icon rect in the click event (bottom-right, above the taskbar); hidden on focus loss (`WindowEvent::Focused(false)`).
- Hide vs destroy/recreate: measure both in Phase 2 (RAM incl. WebView2, reopen latency).
- Plugins: `single-instance` (plus the legacy named mutex), `autostart` (value name `SmartCon`, arg `--startup`). Logging with `tracing` + rolling files in `%LOCALAPPDATA%\SmartCon\Logs`.

## 11. Open questions for the owner

1. **Signal bars** in `concept.png`: drop them, or add an optional HFP signal (and battery) field to the firmware status (backward compatible with the Python app)?
2. **"Enregistrer"**: keep an explicit save button, or save each change immediately (usual for tray utilities)?
3. **Crate layout**: workspace with separate `engine` crate (recommended) or the brief's exact layout?
4. **COM port**: auto-detect the CP210x (`10C4:EA60`) and show the port only in diagnostics? (New behaviour; the current app requires picking a port.)
5. **Toolchain**: OK to install rustup (stable, MSVC) and Visual Studio 2022 Build Tools (C++ workload) on this PC?
