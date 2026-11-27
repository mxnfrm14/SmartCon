//! Incremental SBC (A2DP media) decoder, Phase 5 step 3. Promoted from the
//! step 0 spike (`examples/spike_sbc.rs`), same pipeline as Python
//! `pc/listen.py` `MediaDecoder`: FFmpeg SBC parser -> SBC decoder ->
//! libswresample to s16 interleaved stereo 48 kHz, the resampler being
//! recreated whenever the decoded input format changes.
//!
//! Runs on the serial thread only, never in the render callback. FFmpeg
//! allocates internally (packets, frames); the caller's output buffer is
//! reused across calls so steady-state decoding does not grow it.
//!
//! Linked against the prebuilt BtbN FFmpeg 9.0 LGPL-shared build through
//! `ffmpeg-sys-next` (avcodec + swresample only). The DLLs are copied next to
//! the binaries by `engine/build.rs`.

use std::ffi::{CStr, c_char};
use std::fmt;
use std::ptr;

use ffmpeg_sys_next as ff;

/// AVERROR(EAGAIN): `EAGAIN` is 11 in both the Windows CRT and Linux.
const AVERROR_EAGAIN: i32 = -11;

/// 48 kHz stereo s16 output bytes per frame.
pub const OUTPUT_FRAME_BYTES: usize = 4;

/// FFmpeg error while parsing, decoding or resampling one payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError(pub String);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

/// Media decoder seen by [`super::feed::AudioFeed`]; abstracted so the
/// transition logic can be tested without FFmpeg.
pub trait MediaDecoder {
    /// Appends the 48 kHz stereo s16le bytes decoded from `sbc` to `out`.
    /// On error `out` may hold partial output; the caller discards it.
    fn decode(&mut self, sbc: &[u8], out: &mut Vec<u8>) -> Result<(), DecodeError>;
    /// Drops all decoder state (Python creates a new `MediaDecoder`).
    fn reset(&mut self);
}

fn check(code: i32, what: &str) -> Result<i32, DecodeError> {
    if code >= 0 {
        return Ok(code);
    }
    let mut buf = [0 as c_char; 128];
    // SAFETY: `buf` is a writable, NUL-terminated-on-return buffer of the given size.
    unsafe { ff::av_strerror(code, buf.as_mut_ptr(), buf.len()) };
    // SAFETY: av_strerror always NUL-terminates within `buf`.
    let text = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    Err(DecodeError(format!("{what}: {text} ({code})")))
}

/// FFmpeg contexts of one decoder instance.
struct Contexts {
    codec: *mut ff::AVCodecContext,
    parser: *mut ff::AVCodecParserContext,
    packet: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    swr: *mut ff::SwrContext,
    /// Decoded input format the resampler was built for: (rate, channels, sample format).
    input: Option<(i32, i32, i32)>,
}

impl Contexts {
    fn new() -> Result<Self, DecodeError> {
        // SAFETY: plain FFmpeg allocation calls; every pointer is checked
        // before use and released by `Drop` (which accepts null pointers).
        unsafe {
            let codec = ff::avcodec_find_decoder(ff::AVCodecID::AV_CODEC_ID_SBC);
            if codec.is_null() {
                return Err(DecodeError("SBC decoder missing from this FFmpeg build".into()));
            }
            let this = Self {
                codec: ff::avcodec_alloc_context3(codec),
                parser: ff::av_parser_init(ff::AVCodecID::AV_CODEC_ID_SBC),
                packet: ff::av_packet_alloc(),
                frame: ff::av_frame_alloc(),
                swr: ptr::null_mut(),
                input: None,
            };
            if this.codec.is_null() || this.parser.is_null() || this.packet.is_null() || this.frame.is_null() {
                return Err(DecodeError("FFmpeg allocation failed".into()));
            }
            check(ff::avcodec_open2(this.codec, codec, ptr::null_mut()), "avcodec_open2")?;
            Ok(this)
        }
    }

    fn feed(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> Result<(), DecodeError> {
        while !data.is_empty() {
            let mut packet_data: *mut u8 = ptr::null_mut();
            let mut packet_size = 0;
            let len = i32::try_from(data.len()).map_err(|_| DecodeError("payload too large".into()))?;
            // SAFETY: the parser and codec contexts are valid for `self`'s
            // lifetime; `data` is valid for `len` bytes.
            let used = check(
                unsafe {
                    ff::av_parser_parse2(
                        self.parser,
                        self.codec,
                        &mut packet_data,
                        &mut packet_size,
                        data.as_ptr(),
                        len,
                        ff::AV_NOPTS_VALUE,
                        ff::AV_NOPTS_VALUE,
                        0,
                    )
                },
                "av_parser_parse2",
            )?;
            data = &data[(used as usize).min(data.len())..];
            if packet_size > 0 {
                // SAFETY: `packet` is valid; the parser owns `packet_data`
                // until the next parse call, and the decoder copies it
                // (non-refcounted packet) in `avcodec_send_packet`.
                unsafe {
                    (*self.packet).data = packet_data;
                    (*self.packet).size = packet_size;
                }
                let result = self.decode(out);
                // SAFETY: detach the parser's buffer from our packet.
                unsafe {
                    (*self.packet).data = ptr::null_mut();
                    (*self.packet).size = 0;
                }
                result?;
            } else if used == 0 {
                // Nothing consumed and nothing produced: wait for more data.
                break;
            }
        }
        Ok(())
    }

    fn decode(&mut self, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        // SAFETY: all contexts are valid; `frame` is unreferenced after use.
        unsafe {
            check(ff::avcodec_send_packet(self.codec, self.packet), "avcodec_send_packet")?;
            loop {
                let code = ff::avcodec_receive_frame(self.codec, self.frame);
                if code == AVERROR_EAGAIN || code == ff::AVERROR_EOF {
                    return Ok(());
                }
                check(code, "avcodec_receive_frame")?;
                let result = self.resample(out);
                ff::av_frame_unref(self.frame);
                result?;
            }
        }
    }

    /// Converts the decoded `frame` and appends it to `out`.
    unsafe fn resample(&mut self, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        // SAFETY: `frame` holds a decoded frame (caller); `swr` is (re)built
        // for its format before conversion; `out` is grown to `room` frames
        // before swresample writes into it.
        unsafe {
            let frame = &*self.frame;
            let format = (frame.sample_rate, frame.ch_layout.nb_channels, frame.format);
            if self.input != Some(format) {
                self.input = None;
                self.open_resampler(frame)?;
                self.input = Some(format);
            }
            let room = check(ff::swr_get_out_samples(self.swr, frame.nb_samples), "swr_get_out_samples")?;
            let start = out.len();
            out.resize(start + room as usize * OUTPUT_FRAME_BYTES, 0);
            let dst = out[start..].as_mut_ptr();
            let made = check(
                ff::swr_convert(
                    self.swr,
                    &dst,
                    room,
                    frame.extended_data as *const *const u8,
                    frame.nb_samples,
                ),
                "swr_convert",
            );
            let made = match made {
                Ok(made) => made,
                Err(e) => {
                    out.truncate(start);
                    return Err(e);
                }
            };
            out.truncate(start + made as usize * OUTPUT_FRAME_BYTES);
            Ok(())
        }
    }

    unsafe fn open_resampler(&mut self, frame: &ff::AVFrame) -> Result<(), DecodeError> {
        // SAFETY: `swr_free` accepts null; the layouts are valid for the call.
        unsafe {
            ff::swr_free(&mut self.swr);
            let mut stereo: ff::AVChannelLayout = std::mem::zeroed();
            ff::av_channel_layout_default(&mut stereo, 2);
            check(
                ff::swr_alloc_set_opts2(
                    &mut self.swr,
                    &stereo,
                    ff::AVSampleFormat::AV_SAMPLE_FMT_S16,
                    48_000,
                    &frame.ch_layout,
                    std::mem::transmute::<i32, ff::AVSampleFormat>(frame.format),
                    frame.sample_rate,
                    0,
                    ptr::null_mut(),
                ),
                "swr_alloc_set_opts2",
            )?;
            check(ff::swr_init(self.swr), "swr_init")?;
            Ok(())
        }
    }
}

impl Drop for Contexts {
    fn drop(&mut self) {
        // SAFETY: every free function accepts null pointers; each pointer is
        // owned by this instance only.
        unsafe {
            ff::swr_free(&mut self.swr);
            if !self.parser.is_null() {
                ff::av_parser_close(self.parser);
            }
            ff::avcodec_free_context(&mut self.codec);
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
        }
    }
}

/// FFmpeg-backed SBC decoder (Python `MediaDecoder`). Not `Send`: it lives
/// on the serial thread that created it.
pub struct SbcDecoder {
    contexts: Option<Contexts>,
}

impl SbcDecoder {
    /// Fails only if FFmpeg cannot provide an SBC decoder (broken install).
    pub fn new() -> Result<Self, DecodeError> {
        Contexts::new().map(|c| Self { contexts: Some(c) })
    }

    /// FFmpeg versions and license, for the startup log.
    pub fn library_info() -> String {
        // SAFETY: these return static NUL-terminated strings / plain integers.
        unsafe {
            let license = CStr::from_ptr(ff::avcodec_license()).to_string_lossy();
            format!(
                "avcodec {} swresample {} ({license})",
                ff::avcodec_version(),
                ff::swresample_version()
            )
        }
    }
}

impl MediaDecoder for SbcDecoder {
    fn decode(&mut self, sbc: &[u8], out: &mut Vec<u8>) -> Result<(), DecodeError> {
        match &mut self.contexts {
            Some(contexts) => contexts.feed(sbc, out),
            None => Err(DecodeError("SBC decoder unavailable".into())),
        }
    }

    fn reset(&mut self) {
        // Free the old contexts first, then build fresh ones (Python
        // `decoder = MediaDecoder()`). On failure the next decode reports
        // an error, which is counted and triggers another reset.
        self.contexts = None;
        match Contexts::new() {
            Ok(contexts) => self.contexts = Some(contexts),
            Err(e) => tracing::warn!(error = %e, "SBC decoder reset failed"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const TONE_44100: &[u8] = include_bytes!("../../tests/data/tone_44100_head.sbc");
    const TONE_44100_CHUNKS: &str = include_str!("../../tests/data/tone_44100_head.chunks");
    const TONE_48000: &[u8] = include_bytes!("../../tests/data/tone_48000_head.sbc");
    const TONE_48000_CHUNKS: &str = include_str!("../../tests/data/tone_48000_head.chunks");

    /// (output bytes, FNV-1a 64 of those bytes) of the Python reference
    /// (`tone_*.ref.pcm`, made by `pc/listen.py` `MediaDecoder` with the
    /// same chunking) truncated to what these head chunks produce.
    const TONE_44100_REF: (usize, u64) = (54_544, 0xf9fd_d1ba_1c32_e0cc);
    const TONE_48000_REF: (usize, u64) = (55_808, 0x0080_1d56_29f5_d874);

    pub(crate) fn fnv1a64(data: &[u8]) -> u64 {
        data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    }

    fn chunks(text: &str) -> Vec<usize> {
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().parse().unwrap()).collect()
    }

    fn decode_all(sbc: &[u8], sizes: &[usize]) -> Vec<u8> {
        let mut decoder = SbcDecoder::new().expect("decoder");
        let mut out = Vec::new();
        let mut pos = 0;
        for &size in sizes {
            decoder.decode(&sbc[pos..pos + size], &mut out).expect("decode");
            pos += size;
        }
        assert_eq!(pos, sbc.len());
        out
    }

    /// First firmware chunk (whole SBC frames) of the 48 kHz head vector.
    pub(crate) fn first_chunk() -> &'static [u8] {
        let sizes = chunks(TONE_48000_CHUNKS);
        &TONE_48000[..sizes[0]]
    }

    #[test]
    fn head_vectors_match_python_bit_exact() {
        for (name, sbc, sizes, (len, hash)) in [
            ("tone_44100", TONE_44100, TONE_44100_CHUNKS, TONE_44100_REF),
            ("tone_48000", TONE_48000, TONE_48000_CHUNKS, TONE_48000_REF),
        ] {
            let out = decode_all(sbc, &chunks(sizes));
            println!("{name}: {} bytes, fnv {:#018x}", out.len(), fnv1a64(&out));
            assert_eq!((out.len(), fnv1a64(&out)), (len, hash), "{name}");
        }
    }

    #[test]
    fn reset_gives_the_same_output_as_a_fresh_decoder() {
        let sizes = chunks(TONE_48000_CHUNKS);
        let fresh = decode_all(TONE_48000, &sizes);
        let mut decoder = SbcDecoder::new().unwrap();
        let mut out = Vec::new();
        decoder.decode(&TONE_44100[..4096], &mut out).unwrap();
        decoder.reset();
        out.clear();
        let mut pos = 0;
        for size in sizes {
            decoder.decode(&TONE_48000[pos..pos + size], &mut out).unwrap();
            pos += size;
        }
        assert_eq!(out, fresh);
    }

    #[test]
    fn corrupt_frame_is_an_error() {
        // Same header, broken CRC byte: FFmpeg's SBC decoder rejects it.
        let frame = first_chunk();
        let mut decoder = SbcDecoder::new().unwrap();
        let mut out = Vec::new();
        let mut bad = Vec::new();
        for _ in 0..3 {
            let mut f = frame.to_vec();
            f[3] ^= 0xFF;
            bad.extend(f);
        }
        assert!(decoder.decode(&bad, &mut out).is_err());
    }

    #[test]
    fn library_is_lgpl() {
        let info = SbcDecoder::library_info();
        println!("{info}");
        assert!(info.contains("LGPL"), "{info}");
    }

    /// Full Python reference vectors (~3 s each). Opt-in:
    /// `SMARTCON_SBC_VECTORS=D:\dev\downloads\sbc_vectors cargo test -p
    /// smartcon-engine full_vectors -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the full reference vectors (SMARTCON_SBC_VECTORS)"]
    fn full_vectors_match_python_bit_exact() {
        let Ok(dir) = std::env::var("SMARTCON_SBC_VECTORS") else {
            eprintln!("skipped: set SMARTCON_SBC_VECTORS");
            return;
        };
        let dir = std::path::Path::new(&dir);
        for name in ["tone_44100", "tone_48000"] {
            let read = |ext: &str| std::fs::read(dir.join(format!("{name}.{ext}"))).unwrap();
            let sbc = read("sbc");
            let sizes = chunks(&String::from_utf8(read("chunks")).unwrap());
            let reference = read("ref.pcm");
            let out = decode_all(&sbc, &sizes);
            println!("{name}: rust {} bytes, python {} bytes", out.len(), reference.len());
            assert!(out == reference, "{name}: output differs from Python");
            // Head prefix data for the embedded vectors (see TONE_*_REF).
            let mut head = 0;
            let mut acc = 0;
            for &s in &sizes {
                if acc + s > 12_400 {
                    break;
                }
                acc += s;
                head += 1;
            }
            let head_out = decode_all(&sbc[..acc], &sizes[..head]);
            let prefix = &reference[..head_out.len()];
            println!(
                "{name} head: {head} chunks, {acc} sbc bytes, ref prefix {} bytes fnv {:#018x}",
                prefix.len(),
                fnv1a64(prefix)
            );
        }
    }
}
