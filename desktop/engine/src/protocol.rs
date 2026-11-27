//! ESP32 <-> PC serial framing, ported from `pc/listen.py` and
//! `pc/phone_control.py` (spec: `ETAT_DU_PROJET.md` §8).
//!
//! Frame layout (little-endian):
//! `magic[8] | size u16 | rate u16 | sequence u32 | fnv1a(size..sequence ++ payload) u32 | payload[size]`.

use std::sync::LazyLock;

use serde_json::Value;

pub const CALL_MAGIC: &[u8; 8] = b"PBAUD01!";
pub const MEDIA_MAGIC: &[u8; 8] = b"PBSBC01!";
pub const CONTROL_MAGIC: &[u8; 8] = b"PBCTL01!";
pub const MIC_MAGIC: &[u8; 8] = b"PBMIC01!";

const HEADER: usize = 20;
const MAX_PAYLOAD: usize = 1024;
/// Bytes kept when no magic is found: a magic may straddle two reads.
const TAIL: usize = CALL_MAGIC.len() - 1;
const MAX_LOG_LINE: usize = 2048;
/// Maximum number of phones in a valid status (firmware roster size).
pub const MAX_PHONES: usize = 6;
/// Longest pairing window the firmware can report, in seconds.
pub const MAX_PAIRING: u32 = 60;

/// 32-bit FNV-1a.
pub fn fnv1a(parts: &[&[u8]]) -> u32 {
    let mut value: u32 = 2_166_136_261;
    for part in parts {
        for &byte in *part {
            value = (value ^ u32::from(byte)).wrapping_mul(16_777_619);
        }
    }
    value
}

/// Builds a complete frame. `payload` must be 1..=1024 bytes.
pub fn encode_frame(magic: &[u8; 8], rate: u16, sequence: u32, payload: &[u8]) -> Vec<u8> {
    debug_assert!(!payload.is_empty() && payload.len() <= MAX_PAYLOAD);
    let mut fields = [0u8; 8];
    fields[..2].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    fields[2..4].copy_from_slice(&rate.to_le_bytes());
    fields[4..].copy_from_slice(&sequence.to_le_bytes());
    let mut frame = Vec::with_capacity(HEADER + payload.len());
    frame.extend_from_slice(magic);
    frame.extend_from_slice(&fields);
    frame.extend_from_slice(&fnv1a(&[&fields, payload]).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

/// Microphone frame sent to the ESP32 (`PBMIC01!`). The sequence wraps at 32 bits.
pub fn mic_frame(pcm: &[u8], rate: u16, sequence: u64) -> Vec<u8> {
    encode_frame(MIC_MAGIC, rate, sequence as u32, pcm)
}

/// A valid frame received from the ESP32.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// Call voice, 16-bit mono PCM at 8 or 16 kHz.
    Call {
        rate: u16,
        sequence: u32,
        pcm: Vec<u8>,
    },
    /// A2DP media, raw SBC bytes.
    Media { sequence: u32, sbc: Vec<u8> },
    /// Control payload (status JSON).
    Control(Vec<u8>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Call,
    Media,
    Control,
}

/// Incremental parser. Bytes between frames are passed to the firmware-log
/// extractor; corrupted frames are skipped one byte at a time (resync).
#[derive(Default)]
pub struct Parser {
    buffer: Vec<u8>,
    /// Frames rejected (bad header or checksum).
    pub bad: u64,
    log: FirmwareLog,
}

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds bytes and returns every complete valid frame, in order.
    pub fn feed(&mut self, data: &[u8]) -> Vec<Packet> {
        let mut packets = Vec::new();
        self.buffer.extend_from_slice(data);
        let mut start = 0;
        loop {
            let Some((offset, kind)) = find_magic(&self.buffer[start..]) else {
                let keep_from = self.buffer.len().saturating_sub(TAIL).max(start);
                self.log.feed(&self.buffer[start..keep_from]);
                start = keep_from;
                break;
            };
            self.log.feed(&self.buffer[start..start + offset]);
            start += offset;
            let frame = &self.buffer[start..];
            if frame.len() < HEADER {
                break;
            }
            let size = usize::from(u16::from_le_bytes([frame[8], frame[9]]));
            let rate = u16::from_le_bytes([frame[10], frame[11]]);
            let sequence = u32::from_le_bytes(frame[12..16].try_into().unwrap());
            let expected = u32::from_le_bytes(frame[16..20].try_into().unwrap());
            let header_ok = (1..=MAX_PAYLOAD).contains(&size)
                && match kind {
                    Kind::Media | Kind::Control => rate == 0,
                    Kind::Call => size % 2 == 0 && matches!(rate, 8000 | 16000),
                };
            if !header_ok {
                start += 1;
                self.bad += 1;
                continue;
            }
            if frame.len() < HEADER + size {
                break;
            }
            let payload = &frame[HEADER..HEADER + size];
            if fnv1a(&[&frame[8..16], payload]) != expected {
                start += 1;
                self.bad += 1;
                continue;
            }
            let payload = payload.to_vec();
            packets.push(match kind {
                Kind::Call => Packet::Call {
                    rate,
                    sequence,
                    pcm: payload,
                },
                Kind::Media => Packet::Media {
                    sequence,
                    sbc: payload,
                },
                Kind::Control => Packet::Control(payload),
            });
            start += HEADER + size;
        }
        self.buffer.drain(..start);
        packets
    }

    /// Firmware log lines (`I (`, `W (`, `E (`) found between frames since the last call.
    pub fn take_log_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log.lines)
    }
}

fn find_magic(data: &[u8]) -> Option<(usize, Kind)> {
    data.windows(8).enumerate().find_map(|(i, w)| {
        if w == CALL_MAGIC {
            Some((i, Kind::Call))
        } else if w == MEDIA_MAGIC {
            Some((i, Kind::Media))
        } else if w == CONTROL_MAGIC {
            Some((i, Kind::Control))
        } else {
            None
        }
    })
}

/// Keeps ESP-IDF log lines seen between frames, never frame payloads.
#[derive(Default)]
struct FirmwareLog {
    pending: Vec<u8>,
    lines: Vec<String>,
}

impl FirmwareLog {
    fn feed(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.pending.extend_from_slice(data);
        while let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
            let line = strip_ansi(&self.pending[..end]);
            let line = line.trim_ascii();
            let is_log = [b"I (", b"W (", b"E ("].iter().any(|p| line.starts_with(*p));
            if is_log && self.lines.len() < 256 {
                self.lines.push(String::from_utf8_lossy(line).into_owned());
            }
            self.pending.drain(..=end);
        }
        if self.pending.len() > MAX_LOG_LINE {
            self.pending.clear();
        }
    }
}

/// Removes ANSI colour sequences (`ESC [ digits/; m`).
fn strip_ansi(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        if line[i] == 0x1b && line.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            while j < line.len() && (line[j].is_ascii_digit() || line[j] == b';') {
                j += 1;
            }
            if line.get(j) == Some(&b'm') {
                i = j + 1;
                continue;
            }
        }
        out.push(line[i]);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------- commands

/// Control opcodes (`phone_control.py` `COMMANDS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    Status = 1,
    Pair = 2,
    Cancel = 3,
    Approve = 4,
    Reject = 5,
    Select = 6,
    Disconnect = 7,
    Forget = 8,
}

/// One command for the firmware. `address` is all zeros when unused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlCommand {
    pub opcode: Opcode,
    pub force: bool,
    pub address: [u8; 6],
    pub challenge: u32,
}

impl ControlCommand {
    pub fn simple(opcode: Opcode) -> Self {
        Self {
            opcode,
            force: false,
            address: [0; 6],
            challenge: 0,
        }
    }

    /// 12-byte payload `<BB6sI`.
    pub fn payload(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0] = self.opcode as u8;
        out[1] = u8::from(self.force);
        out[2..8].copy_from_slice(&self.address);
        out[8..].copy_from_slice(&self.challenge.to_le_bytes());
        out
    }

    pub fn frame(&self) -> Vec<u8> {
        encode_frame(CONTROL_MAGIC, 0, 0, &self.payload())
    }
}

/// Parses `AA:BB:CC:DD:EE:FF` (upper-case hex only, like the firmware emits).
pub fn parse_address(text: &str) -> Option<[u8; 6]> {
    let bytes = text.as_bytes();
    if bytes.len() != 17 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, slot) in out.iter_mut().enumerate() {
        let at = i * 3;
        if i < 5 && bytes[at + 2] != b':' {
            return None;
        }
        let hex = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        };
        *slot = hex(bytes[at])? << 4 | hex(bytes[at + 1])?;
    }
    Some(out)
}

pub fn is_address(text: &str) -> bool {
    parse_address(text).is_some()
}

// ------------------------------------------------------------------ status

/// A validated `v:1` status from the firmware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub ready: bool,
    /// `None` when the firmware reports `""`.
    pub selected: Option<String>,
    pub hfp: bool,
    pub a2dp: bool,
    pub call: bool,
    /// Seconds left in the pairing window (0..=60).
    pub pairing: u32,
    /// English text from the firmware (see [`message_key`]).
    pub message: String,
    pub phones: Vec<StatusPhone>,
    pub pending: Option<StatusPending>,
    /// Optional HFP indicators (0..=5); absent from older firmware.
    pub signal: Option<u8>,
    pub battery: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPhone {
    pub address: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPending {
    pub address: String,
    pub number: u32,
    pub challenge: u32,
    pub confirmed: bool,
}

/// Validates a status payload exactly like `phone_control.decode_status`.
/// Anything malformed returns `None`, so it can never enable controls.
/// Unknown keys are ignored; invalid optional `signal`/`battery` are dropped.
pub fn decode_status(payload: &[u8]) -> Option<Status> {
    let value: Value = serde_json::from_slice(payload).ok()?;
    let obj = value.as_object()?;
    int_in(obj.get("v")?, 1, 1)?;
    let phones = obj.get("phones")?.as_array()?;
    if phones.len() > MAX_PHONES {
        return None;
    }
    let phones = phones
        .iter()
        .map(|phone| {
            let phone = phone.as_object()?;
            let address = phone.get("address")?.as_str()?;
            let name = phone.get("name")?.as_str()?;
            is_address(address).then(|| StatusPhone {
                address: address.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let selected = obj.get("selected")?.as_str()?;
    if !selected.is_empty() && !is_address(selected) {
        return None;
    }
    let pairing = int_in(obj.get("pairing")?, 0, u64::from(MAX_PAIRING))? as u32;
    let flag = |key: &str| obj.get(key)?.as_bool();
    let message = obj.get("message")?.as_str()?.to_owned();
    let pending = match obj.get("pending") {
        None | Some(Value::Null) => None,
        Some(pending) => {
            let pending = pending.as_object()?;
            let address = pending.get("address")?.as_str()?;
            if !is_address(address) {
                return None;
            }
            Some(StatusPending {
                address: address.to_owned(),
                number: int_in(pending.get("number")?, 0, 999_999)? as u32,
                challenge: int_in(pending.get("challenge")?, 0, u64::from(u32::MAX))? as u32,
                confirmed: pending.get("confirmed")?.as_bool()?,
            })
        }
    };
    let level = |key: &str| obj.get(key).and_then(|v| int_in(v, 0, 5)).map(|v| v as u8);
    Some(Status {
        ready: flag("ready")?,
        selected: (!selected.is_empty()).then(|| selected.to_owned()),
        hfp: flag("hfp")?,
        a2dp: flag("a2dp")?,
        call: flag("call")?,
        pairing,
        message,
        phones,
        pending,
        signal: level("signal"),
        battery: level("battery"),
    })
}

/// A JSON integer (not a float, not a bool) within `min..=max`.
fn int_in(value: &Value, min: u64, max: u64) -> Option<u64> {
    let n = value.as_u64()?; // None for floats, bools and negatives
    (min..=max).contains(&n).then_some(n)
}

/// Maps a firmware message (English, fixed strings in `main/phone_manager.c`)
/// to an i18n key. Unknown messages return `None`: the UI shows the raw text.
pub fn message_key(message: &str) -> Option<&'static str> {
    static KEYS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
        vec![
            ("Ready", "fw.ready"),
            ("Pairing locked", "fw.pairingLocked"),
            ("Pairing request expired", "fw.pairingRequestExpired"),
            ("Pairing rejected", "fw.pairingRejected"),
            ("Waiting for phone authentication", "fw.waitingAuth"),
            ("Phone already selected", "fw.alreadySelected"),
            ("Call in progress; confirmation required", "fw.callConfirm"),
            ("Unknown phone", "fw.unknownPhone"),
            ("Phone list full; forget a phone first", "fw.listFull"),
            ("Select SmartCon in the phone Bluetooth settings", "fw.selectSmartCon"),
            ("Switching phone", "fw.switching"),
            ("Disconnected; select a phone to reconnect", "fw.disconnected"),
            ("Phone forgotten", "fw.forgotten"),
            ("Compare the number on both devices before approving", "fw.compare"),
            ("Phone must support numeric comparison", "fw.numericRequired"),
            ("Phone approved; pairing locked", "fw.approved"),
            ("Bond deletion failed; phone remains unauthorized", "fw.bondDeleteFailed"),
            ("Calls and media connected", "fw.callsMedia"),
            ("Pairing expired; locked", "fw.pairingExpired"),
            ("Storage error; restart required", "fw.storageError"),
        ]
    });
    if message.starts_with("Authentication failed (") {
        return Some("fw.authFailed");
    }
    KEYS.iter().find(|(m, _)| *m == message).map(|(_, k)| *k)
}

#[cfg(test)]
mod tests {
    //! Ported from `pc/test_protocol.py` and `pc/test_phone_control.py`
    //! (same vectors).
    use super::*;
    use serde_json::json;

    fn call_frame(sequence: u32) -> Vec<u8> {
        encode_frame(CALL_MAGIC, 16000, sequence, b"\x0a\x00\xff\x7f")
    }

    fn feed_in_chunks(parser: &mut Parser, data: &[u8], chunk: usize) -> Vec<Packet> {
        data.chunks(chunk).flat_map(|c| parser.feed(c)).collect()
    }

    fn call_seq(p: &Packet) -> Option<u32> {
        match p {
            Packet::Call { sequence, .. } => Some(*sequence),
            _ => None,
        }
    }

    #[test]
    fn checksum_matches_python() {
        assert_eq!(fnv1a(&[]), 2_166_136_261);
        assert_eq!(fnv1a(&[b"a"]), 0xE40C_292C);
        assert_eq!(fnv1a(&[b"foo", b"bar"]), fnv1a(&[b"foobar"]));
    }

    #[test]
    fn interleaved_media_and_call_with_fragmentation() {
        let pcm = b"\x9c\x11\x22";
        let media = encode_frame(MEDIA_MAGIC, 0, 8, pcm);
        let data = [call_frame(7), b"log\r\n".to_vec(), media, call_frame(9)].concat();
        let result = feed_in_chunks(&mut Parser::new(), &data, 5);
        assert_eq!(result.len(), 3);
        assert_eq!(call_seq(&result[0]), Some(7));
        assert_eq!(
            result[1],
            Packet::Media {
                sequence: 8,
                sbc: pcm.to_vec()
            }
        );
        assert_eq!(call_seq(&result[2]), Some(9));
    }

    #[test]
    fn media_corruption_resynchronizes_to_call() {
        let mut media = MEDIA_MAGIC.to_vec();
        media.extend_from_slice(&3u16.to_le_bytes());
        media.extend_from_slice(&0u16.to_le_bytes());
        media.extend_from_slice(&1u32.to_le_bytes());
        media.extend_from_slice(&0u32.to_le_bytes());
        media.extend_from_slice(b"abc");
        let mut parser = Parser::new();
        let result = parser.feed(&[media, call_frame(2)].concat());
        assert_eq!(result.iter().map(call_seq).collect::<Vec<_>>(), [Some(2)]);
        assert_eq!(parser.bad, 1);
    }

    #[test]
    fn fragmented_frames_and_text() {
        let data = [
            b"boot log\r\n".to_vec(),
            call_frame(1),
            b"log\n".to_vec(),
            call_frame(2),
        ]
        .concat();
        let result = feed_in_chunks(&mut Parser::new(), &data, 1);
        assert_eq!(
            result.iter().map(call_seq).collect::<Vec<_>>(),
            [Some(1), Some(2)]
        );
        assert_eq!(
            result[0],
            Packet::Call {
                rate: 16000,
                sequence: 1,
                pcm: b"\x0a\x00\xff\x7f".to_vec()
            }
        );
    }

    #[test]
    fn recovers_after_corrupt_payload() {
        let mut broken = call_frame(1);
        *broken.last_mut().unwrap() ^= 1;
        let mut parser = Parser::new();
        let result = parser.feed(&[broken, call_frame(3)].concat());
        assert_eq!(result.iter().map(call_seq).collect::<Vec<_>>(), [Some(3)]);
        assert_eq!(parser.bad, 1);
    }

    #[test]
    fn rejects_invalid_headers() {
        let mut parser = Parser::new();
        // Odd call size, wrong call rate, non-zero media rate, oversize.
        let mut odd = encode_frame(CALL_MAGIC, 16000, 1, b"abc");
        odd.extend(encode_frame(CALL_MAGIC, 44100, 1, b"ab"));
        odd.extend(encode_frame(MEDIA_MAGIC, 8000, 1, b"ab"));
        assert!(parser.feed(&odd).is_empty());
        assert_eq!(parser.bad, 3);
    }

    #[test]
    fn microphone_frame() {
        let pcm: Vec<u8> = [-32768i16, 0, 32767]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let packet = mic_frame(&pcm, 8000, 0x1_0000_0001);
        assert_eq!(&packet[..8], b"PBMIC01!");
        assert_eq!(&packet[8..10], &6u16.to_le_bytes());
        assert_eq!(&packet[10..12], &8000u16.to_le_bytes());
        assert_eq!(&packet[12..16], &1u32.to_le_bytes());
        assert_eq!(
            &packet[16..20],
            &fnv1a(&[&packet[8..16], &pcm]).to_le_bytes()
        );
        assert_eq!(&packet[20..], &pcm[..]);
    }

    // ------------------------------------------------ test_phone_control.py

    fn status_json() -> Value {
        json!({
            "v": 1, "ready": true, "selected": "AA:BB:CC:DD:EE:FF", "hfp": true,
            "a2dp": false, "call": false, "pairing": 60, "message": "Pairing open",
            "phones": [{"address": "AA:BB:CC:DD:EE:FF", "name": "My phone"}]
        })
    }

    fn expected_status() -> Status {
        Status {
            ready: true,
            selected: Some("AA:BB:CC:DD:EE:FF".into()),
            hfp: true,
            a2dp: false,
            call: false,
            pairing: 60,
            message: "Pairing open".into(),
            phones: vec![StatusPhone {
                address: "AA:BB:CC:DD:EE:FF".into(),
                name: "My phone".into(),
            }],
            pending: None,
            signal: None,
            battery: None,
        }
    }

    fn status_frame(value: &Value) -> Vec<u8> {
        encode_frame(CONTROL_MAGIC, 0, 0, value.to_string().as_bytes())
    }

    fn control_payload(p: &Packet) -> &[u8] {
        match p {
            Packet::Control(payload) => payload,
            other => panic!("expected control, got {other:?}"),
        }
    }

    #[test]
    fn firmware_logs_survive_fragmentation_without_logging_audio_payloads() {
        let payload = b"I (999) NOT_A_LOG: private audio bytes\n";
        let media = encode_frame(MEDIA_MAGIC, 0, 7, payload);
        let wire = [
            b"\x1b[0;32mI (123) BT_MEDIA: A2DP audio state: 2\x1b[0m\r\n".to_vec(),
            media,
        ]
        .concat();
        let mut parser = Parser::new();
        let packets = feed_in_chunks(&mut parser, &wire, 3);
        assert_eq!(
            packets,
            [Packet::Media {
                sequence: 7,
                sbc: payload.to_vec()
            }]
        );
        assert_eq!(
            parser.take_log_lines(),
            ["I (123) BT_MEDIA: A2DP audio state: 2"]
        );
    }

    #[test]
    fn commands_have_fixed_layout_and_bound_approval_to_request() {
        let command = ControlCommand {
            opcode: Opcode::Approve,
            force: false,
            address: parse_address("AA:BB:CC:DD:EE:FF").unwrap(),
            challenge: 123,
        };
        let packets = Parser::new().feed(&command.frame());
        let mut expected = vec![4u8, 0, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        expected.extend_from_slice(&123u32.to_le_bytes());
        assert_eq!(packets, [Packet::Control(expected)]);
        assert!(parse_address("not an address").is_none());
        assert!(parse_address("aa:bb:cc:dd:ee:ff").is_none());
        assert!(parse_address("AA-BB-CC-DD-EE-FF").is_none());
    }

    #[test]
    fn fragmented_status_and_media_stay_separate() {
        let payload = b"\x9c\x10\x11";
        let media = encode_frame(MEDIA_MAGIC, 0, 7, payload);
        let data = [
            b"firmware log\n".to_vec(),
            status_frame(&status_json()),
            media,
        ]
        .concat();
        let packets = feed_in_chunks(&mut Parser::new(), &data, 7);
        assert_eq!(
            decode_status(control_payload(&packets[0])),
            Some(expected_status())
        );
        assert_eq!(
            packets[1],
            Packet::Media {
                sequence: 7,
                sbc: payload.to_vec()
            }
        );
    }

    #[test]
    fn corrupted_control_frame_is_rejected_and_parser_recovers() {
        let mut bad = status_frame(&status_json());
        *bad.last_mut().unwrap() ^= 1;
        let mut parser = Parser::new();
        let packets = parser.feed(&[bad, status_frame(&status_json())].concat());
        assert_eq!(packets.len(), 1);
        assert_eq!(
            decode_status(control_payload(&packets[0])),
            Some(expected_status())
        );
        assert_eq!(parser.bad, 1);
    }

    #[test]
    fn malformed_or_unsupported_status_cannot_enable_controls() {
        let cases = [
            ("v", json!(2)),
            ("pairing", json!(-1)),
            ("pairing", json!(61)),
            ("pairing", json!(true)),
            ("phones", json!([{}])),
            ("selected", json!(12)),
            ("ready", json!("true")),
            (
                "pending",
                json!({"address": "AA:BB:CC:DD:EE:FF", "number": 1_000_000}),
            ),
            // Rust-only extras.
            ("v", json!(1.0)),
            ("pairing", json!(5.5)),
            ("phones", json!(vec![json!({"address": "AA:BB:CC:DD:EE:FF", "name": "x"}); 7])),
        ];
        for (key, value) in cases {
            let mut malformed = status_json();
            malformed[key] = value.clone();
            assert_eq!(
                decode_status(malformed.to_string().as_bytes()),
                None,
                "{key}={value}"
            );
        }
        let mut missing = status_json();
        missing.as_object_mut().unwrap().remove("selected");
        assert_eq!(decode_status(missing.to_string().as_bytes()), None);
        assert_eq!(decode_status(b"not json"), None);
    }

    #[test]
    fn pending_and_optional_levels() {
        let mut value = status_json();
        value["selected"] = json!("");
        value["pending"] = json!({"address": "11:22:33:44:55:66", "number": 42,
                                  "challenge": 4_294_967_295u32, "confirmed": false});
        value["signal"] = json!(4);
        value["battery"] = json!(9); // out of range: dropped, status still valid
        value["future"] = json!("ignored");
        let status = decode_status(value.to_string().as_bytes()).unwrap();
        assert_eq!(status.selected, None);
        assert_eq!(
            status.pending,
            Some(StatusPending {
                address: "11:22:33:44:55:66".into(),
                number: 42,
                challenge: u32::MAX,
                confirmed: false
            })
        );
        assert_eq!((status.signal, status.battery), (Some(4), None));
        value["pending"] = Value::Null;
        assert!(decode_status(value.to_string().as_bytes()).unwrap().pending.is_none());
    }

    /// Bytes produced by the Python app (`command_frame`, `mic_frame`).
    #[test]
    fn frames_are_byte_identical_to_python() {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let forget = ControlCommand {
            opcode: Opcode::Forget,
            force: true,
            address: parse_address("A4:83:E7:12:34:56").unwrap(),
            challenge: 0,
        };
        assert_eq!(
            hex(&forget.frame()),
            "504243544c3031210c000000000000001830477e0801a483e712345600000000"
        );
        assert_eq!(
            hex(&ControlCommand::simple(Opcode::Status).frame()),
            "504243544c3031210c000000000000006809a9af010000000000000000000000"
        );
        let pcm: Vec<u8> = (0..10).collect();
        assert_eq!(
            hex(&mic_frame(&pcm, 16000, 77)),
            "50424d49433031210a00803e4d0000002f985bfd00010203040506070809"
        );
    }

    #[test]
    fn firmware_messages_map_to_keys() {
        assert_eq!(message_key("Pairing locked"), Some("fw.pairingLocked"));
        assert_eq!(
            message_key("Authentication failed (0x05); forget SmartCon on phone, then retry"),
            Some("fw.authFailed")
        );
        assert_eq!(message_key("Something new"), None);
    }
}
