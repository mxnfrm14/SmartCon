---
name: serial-protocol
description: Reference for the SmartCon ESP32<->PC serial framing (PBAUD/PBMIC/PBSBC/PBCTL frames, control opcodes) and the checklist for changing it. Use whenever touching main/audio_serial.c, main/phone_manager.c control handling, pc/listen.py or pc/phone_control.py framing/commands.
---

Authoritative spec: `ETAT_DU_PROJET.md` §8 — read it before changing anything; it wins over this summary if they differ.

## Frame format (little-endian)
20-byte header: `magic[8] | len u16 | rate u16 | seq u32 | fnv1a u32`, then `len` payload bytes (1–1024).
FNV-1a 32-bit covers len, rate, seq and payload.

| Magic | Direction | Content |
|---|---|---|
| `PBAUD01!` | ESP → PC | call PCM |
| `PBMIC01!` | PC → ESP | mic PCM during calls |
| `PBSBC01!` | ESP → PC | A2DP SBC media, `rate=0` |
| `PBCTL01!` | both | control |

Control command (PC → ESP), 12 bytes: `opcode u8, force u8, addr[6], challenge u32`.
Opcodes 1–8: status, pair, cancel, approve, reject, select, disconnect, forget.
Reply: versioned JSON, ≤1024 bytes.

Constraints: link is 921600 baud — SBC bitpool is capped at 53 to fit. Text logs share the ESP→PC stream, so the PC parser must resync on magic. Approve/reject is bound to BT address + challenge; don't weaken that.

## Change checklist
1. Firmware side: `main/audio_serial.c` (framing), `main/phone_manager.c` / `pairing_security.c` (control semantics).
2. PC side: `pc/listen.py` (framing/audio), `pc/phone_control.py` (control), and any version field in the JSON reply.
3. Tests in `pc/test_*.py` — update/add cases; run `.\.venv-audio\Scripts\python.exe -m unittest discover -s pc -v`.
4. Update ETAT_DU_PROJET.md §8 (in English for new text).
5. Bump the magic/version if old firmware and new PC app (or vice versa) would misinterpret each other.
6. Also note the change for the planned Rust port (`PLAN_MIGRATION_RUST_TAURI.md`, `protocol` module).
