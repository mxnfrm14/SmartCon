---
name: flash
description: Build and flash the SmartCon ESP32 firmware over COM3 (optionally open the serial monitor). Use when firmware changes need to go onto the device.
---

Flash the firmware. Port: `$ARGUMENTS` if given, otherwise `COM3`.

1. **Announce first.** Tell the user what will be flashed (which changes / commit) and on which port before running anything that writes to the device.
2. **Free the serial port.** The port is exclusive. Check for processes holding it (tray app `pc\tray_app.py`, `pc\listen.py`, `SmartCon.exe`, an `idf.py monitor`):
   `Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'tray_app|listen\.py|SmartCon|idf\.py.*monitor' } | Select-Object ProcessId, CommandLine`
   If any are running, ask the user to close them (do not kill them silently).
3. **Build + flash** from an ESP-IDF 6.1 initialized shell (`C:\esp\v6.1\esp-idf\export.ps1` if `idf.py` isn't on PATH):
   `idf.py -B build_audio_pc -p <PORT> build flash`
   Always use `-B build_audio_pc`; the PC tests depend on its `compile_commands.json`.
4. On failure: report the error verbatim. "Failed to connect"/port busy usually means step 2 was missed or the board needs BOOT held.
5. Only if the user wants logs: `idf.py -B build_audio_pc -p <PORT> monitor`. Note the monitor occupies the port — the PC app can't run at the same time, and the stream also carries binary audio frames.
6. Remind the user that hardware validation (pairing, calls, media) is theirs to perform.
