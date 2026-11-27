//! Phase 5 spike (b): FFmpeg SBC decoding from Rust, compared with `pc/listen.py`.
//!
//! Same pipeline as Python's `MediaDecoder`: FFmpeg SBC parser -> SBC decoder ->
//! resampler to s16 interleaved stereo 48 kHz (recreated when the input format
//! changes). Input is fed chunk by chunk exactly as recorded in `<name>.chunks`,
//! and the concatenated output is compared with `<name>.ref.pcm` (Python output).
//!
//! Since Phase 5 step 3 the engine decoder lives in `src/audio/sbc.rs`; with
//! the `[env]` of `desktop/.cargo/config.toml` and the DLLs copied by
//! `engine/build.rs`, the env vars below are no longer needed.
//!
//! Run (from `desktop/`):
//!   $env:FFMPEG_DIR = 'D:\dev\ffmpeg\ffmpeg-n9.0-latest-win64-lgpl-shared-9.0'
//!   $env:LIBCLANG_PATH = 'D:\dev\llvm-23\LLVM\bin'
//!   $env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"
//!   cargo run --release -p smartcon-engine --features spike-sbc --example spike_sbc -- D:\dev\downloads\sbc_vectors

use std::ffi::CStr;
use std::path::Path;
use std::ptr;
use std::time::Instant;

use ffmpeg_sys_next as ff;

const EAGAIN: i32 = 11; // Windows CRT value; AVERROR(EAGAIN) = -11.

fn check(code: i32, what: &str) -> Result<i32, String> {
    if code >= 0 {
        return Ok(code);
    }
    let mut buf = [0 as std::ffi::c_char; 128];
    unsafe { ff::av_strerror(code, buf.as_mut_ptr(), buf.len()) };
    let text = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    Err(format!("{what}: {text} ({code})"))
}

/// Incremental SBC decoder; drop and recreate it after loss, pause or a call.
struct MediaDecoder {
    codec: *mut ff::AVCodecContext,
    parser: *mut ff::AVCodecParserContext,
    packet: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    swr: *mut ff::SwrContext,
    input: Option<(i32, i32, i32)>, // (rate, channels, sample format)
}

impl MediaDecoder {
    fn new() -> Result<Self, String> {
        unsafe {
            let codec = ff::avcodec_find_decoder(ff::AVCodecID::AV_CODEC_ID_SBC);
            if codec.is_null() {
                return Err("SBC decoder not in this FFmpeg build".into());
            }
            let mut this = Self {
                codec: ff::avcodec_alloc_context3(codec),
                parser: ff::av_parser_init(ff::AVCodecID::AV_CODEC_ID_SBC),
                packet: ff::av_packet_alloc(),
                frame: ff::av_frame_alloc(),
                swr: ptr::null_mut(),
                input: None,
            };
            if this.codec.is_null() || this.parser.is_null() || this.packet.is_null() || this.frame.is_null() {
                return Err("FFmpeg allocation failed".into());
            }
            check(ff::avcodec_open2(this.codec, codec, ptr::null_mut()), "avcodec_open2")?;
            this.input = None;
            Ok(this)
        }
    }

    /// Append the 48 kHz stereo s16 samples decoded from `data` to `out`.
    fn feed(&mut self, mut data: &[u8], out: &mut Vec<i16>) -> Result<(), String> {
        unsafe {
            while !data.is_empty() {
                let mut packet_data: *mut u8 = ptr::null_mut();
                let mut packet_size = 0;
                let used = check(
                    ff::av_parser_parse2(self.parser, self.codec, &mut packet_data, &mut packet_size,
                                         data.as_ptr(), data.len() as i32,
                                         ff::AV_NOPTS_VALUE, ff::AV_NOPTS_VALUE, 0),
                    "av_parser_parse2",
                )?;
                data = &data[used as usize..];
                if packet_size > 0 {
                    (*self.packet).data = packet_data;
                    (*self.packet).size = packet_size;
                    self.decode(out)?;
                }
            }
        }
        Ok(())
    }

    unsafe fn decode(&mut self, out: &mut Vec<i16>) -> Result<(), String> {
        unsafe {
            check(ff::avcodec_send_packet(self.codec, self.packet), "avcodec_send_packet")?;
            loop {
                let code = ff::avcodec_receive_frame(self.codec, self.frame);
                if code == -EAGAIN || code == ff::AVERROR_EOF {
                    return Ok(());
                }
                check(code, "avcodec_receive_frame")?;
                let frame = &*self.frame;
                let format = (frame.sample_rate, frame.ch_layout.nb_channels, frame.format);
                if self.input != Some(format) {
                    self.open_resampler(frame)?;
                    self.input = Some(format);
                }
                let room = check(ff::swr_get_out_samples(self.swr, frame.nb_samples), "swr_get_out_samples")?;
                let start = out.len();
                out.resize(start + room as usize * 2, 0);
                let mut dst = out[start..].as_mut_ptr() as *mut u8;
                let made = check(
                    ff::swr_convert(self.swr, &mut dst, room, frame.extended_data as *const *const u8, frame.nb_samples),
                    "swr_convert",
                )?;
                out.truncate(start + made as usize * 2);
                ff::av_frame_unref(self.frame);
            }
        }
    }

    unsafe fn open_resampler(&mut self, frame: &ff::AVFrame) -> Result<(), String> {
        unsafe {
            ff::swr_free(&mut self.swr);
            let mut stereo: ff::AVChannelLayout = std::mem::zeroed();
            ff::av_channel_layout_default(&mut stereo, 2);
            check(
                ff::swr_alloc_set_opts2(&mut self.swr, &stereo, ff::AVSampleFormat::AV_SAMPLE_FMT_S16, 48_000,
                                        &frame.ch_layout, std::mem::transmute::<i32, ff::AVSampleFormat>(frame.format),
                                        frame.sample_rate, 0, ptr::null_mut()),
                "swr_alloc_set_opts2",
            )?;
            check(ff::swr_init(self.swr), "swr_init")?;
            Ok(())
        }
    }
}

impl Drop for MediaDecoder {
    fn drop(&mut self) {
        unsafe {
            ff::swr_free(&mut self.swr);
            ff::av_parser_close(self.parser);
            ff::avcodec_free_context(&mut self.codec);
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
        }
    }
}

fn compare(dir: &Path, name: &str) -> Result<bool, String> {
    let read = |ext: &str| std::fs::read(dir.join(format!("{name}.{ext}"))).map_err(|e| format!("{name}.{ext}: {e}"));
    let sbc = read("sbc")?;
    let chunks: Vec<usize> = String::from_utf8(read("chunks")?).map_err(|e| e.to_string())?
        .lines().map(|l| l.trim().parse().unwrap()).collect();
    let reference: Vec<i16> = read("ref.pcm")?.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();

    let mut decoder = MediaDecoder::new()?;
    let mut out = Vec::with_capacity(reference.len() + 4096);
    let started = Instant::now();
    let mut pos = 0;
    for size in chunks {
        decoder.feed(&sbc[pos..pos + size], &mut out)?;
        pos += size;
    }
    let elapsed = started.elapsed();
    let common = out.len().min(reference.len());
    let differ = (0..common).filter(|&i| out[i] != reference[i]).count();
    let max_diff = (0..common).map(|i| (out[i] as i32 - reference[i] as i32).abs()).max().unwrap_or(0);
    let audio_s = reference.len() as f64 / 2.0 / 48_000.0;
    println!(
        "{name}: rust {} frames, python {} frames, {differ} samples differ (max |diff| {max_diff}); \
         decode {:.1} ms for {audio_s:.2} s of audio ({:.3}% of real time)",
        out.len() / 2, reference.len() / 2, elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() / audio_s * 100.0,
    );
    Ok(out.len() == reference.len() && differ == 0)
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| r"D:\dev\downloads\sbc_vectors".into());
    unsafe {
        println!("avcodec {}  swresample {}", ff::avcodec_version(), ff::swresample_version());
        let license = CStr::from_ptr(ff::avcodec_license()).to_string_lossy().into_owned();
        let config = CStr::from_ptr(ff::avcodec_configuration()).to_string_lossy().into_owned();
        println!("license: {license}");
        println!("gpl enabled: {}", config.contains("--enable-gpl"));
    }
    let mut ok = true;
    for name in ["tone_44100", "tone_48000"] {
        match compare(Path::new(&dir), name) {
            Ok(same) => ok &= same,
            Err(e) => {
                eprintln!("{name}: FAILED: {e}");
                ok = false;
            }
        }
    }
    println!("{}", if ok { "OK: bit-exact with Python" } else { "MISMATCH (see above)" });
    std::process::exit(if ok { 0 } else { 1 });
}
