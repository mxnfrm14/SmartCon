# SmartCon — Resource baseline (Python version)

Reference measurements of the current Python app, used later to compare the Tauri/Rust version (brief §7 Phase 1, §10). The memory reduction is a **goal to measure, not a promised gain**.

## Method

Script: `tools\measure-process.ps1`. It samples the root process **and all its descendant processes** every 2 s, so the same script will include the `msedgewebview2.exe` children of the Tauri app.

```powershell
powershell -ExecutionPolicy Bypass -File tools\measure-process.ps1 -Name SmartCon -Seconds 120 -Label <scenario>
```

- **WorkingSetMB**: sum of working sets (RAM physically used, includes shared pages; this is what Task Manager "Memory" roughly shows).
- **PrivateMB**: sum of private bytes (memory owned by the processes; better for leak detection).
- **CpuPercent**: share of the **whole machine** (all logical cores). Multiply by the core count for "% of one core".
- CSV for each run: `build_desktop\measurements\` (gitignored).
- Always measure the **built exe** (what users run), after the app has been running for at least 5 minutes, with no other SmartCon instance.

Test machine: 16 logical cores, Windows 11 Home (build 26300); ESP32 on COM3 via CP210x; other hardware details in `ETAT_DU_PROJET.md` §3.

## Results

### Python app — `dist\SmartCon\SmartCon.exe`

Build of 2026-11-10 19:02 (PyInstaller onefile; **predates** commit `f0a4de0` — rebuild and re-measure before the final comparison). Launched by Windows startup (`--startup`), uptime ~2.5 h at measurement time, popup hidden. Settings: default output and mic, mic enabled, ducking enabled.

| Scenario | Date | Processes | Working set MB (avg / max) | Private MB (avg / max) | CPU % machine (avg / max) | ≈ % of one core | Threads | Handles |
|---|---|---|---|---|---|---|---|---|
| Idle, bridge connected, no audio, window hidden | 2026-11-24 15:16, 120 s | 2 | 59.9 / 60.0 | 48.3 / 48.4 | 0.12 / 0.65 | ≈ 2 % | 25 | 524 |
| Idle, window **visible** | — | | | | | | | |
| Bridge **stopped**, app in tray | — | | | | | | | |
| Media playback (music) | — | | | | | | | |
| Phone call (voice + mic) | — | | | | | | | |
| Music → call → music | — | | | | | | | |
| Long session (≥ 1 h media, sampled every 30 s) | — | | | | | | | |

Context of the idle measurement (from `%APPDATA%\SmartCon\app.log`): serial link up (~300 B/s of status/log traffic), 0 loss, 0 invalid frames, 0 SBC errors; playback stream open and playing silence (underruns increase ~50/s, expected when idle).

Processes: PyInstaller bootloader (~8.5 MB WS) + Python child (~51.5 MB WS).

## Remaining measurements — procedure

Hardware scenarios need the iPhone, so they are run by the owner (or by Claude with the owner present):

1. Rebuild the exe from the current code: `powershell -ExecutionPolicy Bypass -File .\pc\build_windows.ps1`, quit the running app, start the new exe, wait 5 minutes.
2. For each scenario, start it **before** the measurement and keep it running during the full 120 s:
   - *Window visible*: open "Ouvrir les réglages" from the tray.
   - *Bridge stopped*: tray → Arrêter.
   - *Media*: play music from the iPhone to SmartCon.
   - *Call*: call voicemail, keep the line open, speak occasionally.
   - *Transitions*: start music, receive a call, hang up, let music resume (use `-Seconds 300`).
   - *Long session*: `-Seconds 3600 -IntervalSeconds 30` during media playback; check that `PrivateMB` does not grow steadily.
3. Copy the summary lines into the table above with the date, and note the `app.log` counters (loss, invalid, SBC errors, underruns, overruns) for audio scenarios.

## Tauri version (to be filled in Phase 2+)

Same scenarios, same script (`-Name smartcon` with the Tauri exe), always including the WebView2 processes.

### Phase 2 — popup hidden vs destroyed (2026-11-27, simulated data, release build)

Automated with a script (open = second launch of the exe → running instance shows the popup; close = focus the taskbar → hide on blur; visibility checked with `IsWindowVisible`). 30 s samples, 2 s interval. CSVs in `build_desktop\measurements\` (labels `v2-*`, `hide-nogpu-*`, `final-default-*`).

| Variant | Never opened | Visible (WS / private MB, CPU %) | Hidden after use | After 50 open/close | WebView2 procs when closed | Reopen latency |
|---|---|---|---|---|---|---|
| hide, GPU (first build, animations not paused) | 16.6 MB | 390 / 362, 2.35 % | 394 / 358, **2.32 %** | 396 / 361, 2.14 % | 6 | 54 ms |
| hide, GPU (animations paused on blur) | 16.6 MB | 360 / 187, 0.09 % | 368 / 185, 0.54 % | 377 / 191, 0.02 % | 6 | 13–114 ms |
| hide, `--disable-gpu` | 16.6 MB | 336 / 115, 1.23 % | 344 / 113, 1.11 % | 346 / 114, 1.02 % | 6 | 53 ms |
| destroy, GPU | 16.6 MB | 360 / 183, 0.72 % | — | **30 / 10, 0.00 %** | **0** | 230–1060 ms (create) |
| destroy, `--disable-gpu` | 16.6 MB | 329 / 108, 0.46 % | — | **30 / 11, 0.00 %** | **0** | 227–252 ms (create) |
| **final default** (destroy + `--disable-gpu`, config file) | 16.6 MB | 329 / 108, 0.41 % | 342 / 111, 0.02 % ¹ | **30 / 10, 0.00 %** | **0** ¹ | 315 ms first, 13–321 ms later |

All 50/50 cycles succeeded in every final variant. "Never opened" = `--startup`, popup not created yet (window is created lazily).

**Decision:** destroy the popup on hide + WebView2 `--disable-gpu` (now the default; `SMARTCON_POPUP=hide` keeps the old behaviour). Idle in the tray: **~30 MB, 0 % CPU** (Python: 60 MB, 0.12 %). Cost: ~240 ms to open the popup instead of ~50 ms. Visible popup: ~330 MB WS / ~110 MB private for as long as it is open. 

¹ **Open issue:** a direct `destroy()` from the blur handler occasionally leaves the window alive but invisible (WebView2 stays, ~340 MB); it is reused (fast reopen) and destroyed on the next open/close, so it does not accumulate (after 50 cycles: 0 WebView2 processes). A deferred destroy (`run_on_main_thread` 500 ms later) made it worse: 46/50 opens, main thread stalled (single-instance forwarding timeout, error 1460) — reverted. To investigate in a later phase.

Fixed along the way: animations now pause on blur (CPU while hidden was 2.3 %), and blur is ignored for 400 ms after show (the popup sometimes hid itself right after creation).
