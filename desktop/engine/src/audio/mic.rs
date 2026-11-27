//! Microphone path (Phase 5 step 2), platform-independent part. Follows
//! `pc/listen.py` `_run_bridge` (`capture` and `send_microphone`):
//!
//! - [`Mic`] is shared by three threads: the serial thread updates the call
//!   gate from received audio frames ([`Mic::on_audio`]), the capture thread
//!   pushes downsampled blocks, and the serial thread pops and sends them.
//! - [`Capture`] (capture thread) groups WASAPI packets into 960-frame blocks
//!   (Python's PortAudio `blocksize=960`, 20 ms), and for each block: gate on
//!   call audio received < 300 ms ago, downsample 48 kHz → call rate, queue.
//! - [`Sender`] (serial thread) pops blocks, drops those older than 100 ms
//!   and builds `PBMIC01!` frames with a per-link sequence.
//!
//! The queue is a preallocated lock-free SPSC of 5 blocks (Python
//! `queue.Queue(maxsize=5)`): when full, the *newest* block is dropped and
//! counted (Python `put_nowait` → `queue.Full` → `mic_drops += 1`). Slots
//! are atomics, so this is safe Rust like [`super::ring`].

use std::sync::atomic::{AtomicI16, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::dsp;
use crate::protocol;

/// Capture block: 20 ms at 48 kHz (Python `blocksize=960`).
pub const BLOCK_FRAMES: usize = 960;
/// Microphone data is only sent while call audio arrived this recently (Python 0.3 s).
pub const CALL_AUDIO_WINDOW: Duration = Duration::from_millis(300);
/// Blocks older than this when dequeued are dropped (Python 0.1 s).
pub const MAX_AGE: Duration = Duration::from_millis(100);
/// Queue length (Python `queue.Queue(maxsize=5)`).
pub const QUEUE_BLOCKS: usize = 5;
/// Samples in one downsampled block at 16 kHz (the largest call rate).
pub const MAX_BLOCK_SAMPLES: usize = BLOCK_FRAMES * 16_000 / 48_000;
/// Microphone gain (Python default `--mic-gain 1.0`; configurable in step 7).
pub const GAIN: f64 = 1.0;
/// Most channels captured (mono, or stereo fallback like Python).
pub const MAX_CHANNELS: usize = 2;

/// Counters for the 5 s stats line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MicCounters {
    /// Complete 20 ms blocks captured (gated or not).
    pub captured: u64,
    /// Blocks queued for sending (gate open).
    pub queued: u64,
    /// Blocks dropped because the queue was full (Python `micro_pertes`).
    pub dropped: u64,
    /// Blocks dropped because they were older than 100 ms when dequeued
    /// (Python drops them silently).
    pub stale: u64,
    /// `PBMIC01!` frames written (Python `micro_paquets`).
    pub sent: u64,
    /// Peak |sample| of the last queued block (Python `micro_niveau`, /32768).
    pub peak: u32,
}

struct Slot {
    rate: AtomicU32,
    len: AtomicU32,
    captured: AtomicU64,
    samples: [AtomicI16; MAX_BLOCK_SAMPLES],
}

impl Slot {
    fn new() -> Self {
        Self {
            rate: AtomicU32::new(0),
            len: AtomicU32::new(0),
            captured: AtomicU64::new(0),
            samples: std::array::from_fn(|_| AtomicI16::new(0)),
        }
    }
}

/// A block taken from the queue by [`Mic::pop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub rate: u32,
    /// Payload bytes written to the caller's buffer.
    pub len: usize,
    pub captured: Instant,
}

pub struct Mic {
    /// Time base for the `u64` nanosecond timestamps (0 = never).
    epoch: Instant,
    /// Rate of the last audio frame received (0 = media), Python `active_rate`.
    rate: AtomicU32,
    /// When it arrived if it was call audio, else 0 (Python `last_audio`).
    last_call: AtomicU64,
    slots: Box<[Slot]>,
    /// Next block to write (capture thread only).
    write: AtomicU64,
    /// Next block to read (serial thread only).
    read: AtomicU64,
    captured: AtomicU64,
    queued: AtomicU64,
    dropped: AtomicU64,
    stale: AtomicU64,
    sent: AtomicU64,
    peak: AtomicU32,
}

impl Default for Mic {
    fn default() -> Self {
        Self::new()
    }
}

impl Mic {
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            rate: AtomicU32::new(0),
            last_call: AtomicU64::new(0),
            slots: (0..QUEUE_BLOCKS).map(|_| Slot::new()).collect(),
            write: AtomicU64::new(0),
            read: AtomicU64::new(0),
            captured: AtomicU64::new(0),
            queued: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            peak: AtomicU32::new(0),
        }
    }

    fn stamp(&self, t: Instant) -> u64 {
        // +1 so that 0 keeps meaning "never".
        t.saturating_duration_since(self.epoch).as_nanos() as u64 + 1
    }

    fn instant(&self, stamp: u64) -> Instant {
        self.epoch + Duration::from_nanos(stamp.saturating_sub(1))
    }

    // ------------------------------------------------------- serial: gate

    /// Every audio frame from the ESP32 (`rate` 8000/16000 call, 0 media),
    /// like Python `active_rate = rate; last_audio = now if rate else 0.0`.
    pub fn on_audio(&self, rate: u16, now: Instant) {
        let stamp = if rate == 0 { 0 } else { self.stamp(now) };
        self.last_call.store(stamp, Ordering::Relaxed);
        self.rate.store(u32::from(rate), Ordering::Relaxed);
    }

    /// Closes the gate (the link closed: no call audio any more).
    pub fn reset_gate(&self) {
        self.last_call.store(0, Ordering::Relaxed);
        self.rate.store(0, Ordering::Relaxed);
    }

    /// The call rate to capture at, if call audio arrived within 300 ms
    /// (Python: `rate not in (8000, 16000) or now - recent > 0.3` → skip).
    pub fn gate(&self, now: Instant) -> Option<u32> {
        let rate = self.rate.load(Ordering::Relaxed);
        let last = self.last_call.load(Ordering::Relaxed);
        let open = matches!(rate, 8000 | 16000)
            && last != 0
            && now.saturating_duration_since(self.instant(last)) <= CALL_AUDIO_WINDOW;
        open.then_some(rate)
    }

    // ---------------------------------------------- capture thread: queue

    /// Queues one downsampled block, or drops it (newest) if the queue is
    /// full. Real-time safe.
    fn push(&self, rate: u32, pcm: &[i16], captured: Instant) {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        if write - read >= QUEUE_BLOCKS as u64 {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let slot = &self.slots[(write % QUEUE_BLOCKS as u64) as usize];
        let n = pcm.len().min(MAX_BLOCK_SAMPLES);
        for (dst, &s) in slot.samples.iter().zip(&pcm[..n]) {
            dst.store(s, Ordering::Relaxed);
        }
        slot.rate.store(rate, Ordering::Relaxed);
        slot.len.store(n as u32, Ordering::Relaxed);
        slot.captured.store(self.stamp(captured), Ordering::Relaxed);
        self.write.store(write + 1, Ordering::Release);
        self.queued.fetch_add(1, Ordering::Relaxed);
    }

    // ------------------------------------------------ serial thread: queue

    /// Takes the oldest queued block, its PCM written to `out` as s16le.
    pub fn pop(&self, out: &mut [u8; MAX_BLOCK_SAMPLES * 2]) -> Option<Block> {
        let read = self.read.load(Ordering::Relaxed);
        if read == self.write.load(Ordering::Acquire) {
            return None;
        }
        let slot = &self.slots[(read % QUEUE_BLOCKS as u64) as usize];
        let len = slot.len.load(Ordering::Relaxed) as usize;
        for (dst, src) in out.as_chunks_mut::<2>().0.iter_mut().zip(&slot.samples[..len]) {
            *dst = src.load(Ordering::Relaxed).to_le_bytes();
        }
        let block = Block {
            rate: slot.rate.load(Ordering::Relaxed),
            len: len * 2,
            captured: self.instant(slot.captured.load(Ordering::Relaxed)),
        };
        self.read.store(read + 1, Ordering::Release);
        Some(block)
    }

    /// Drops every queued block (serial side, when a new link starts).
    pub fn discard(&self) {
        self.read.store(self.write.load(Ordering::Acquire), Ordering::Release);
    }

    pub fn counters(&self) -> MicCounters {
        MicCounters {
            captured: self.captured.load(Ordering::Relaxed),
            queued: self.queued.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            stale: self.stale.load(Ordering::Relaxed),
            sent: self.sent.load(Ordering::Relaxed),
            peak: self.peak.load(Ordering::Relaxed),
        }
    }
}

/// Capture-thread state: accumulates interleaved s16 48 kHz samples into
/// 960-frame blocks. All buffers are preallocated; [`Capture::write`] and
/// [`Capture::write_silence`] never allocate, lock or block.
pub struct Capture<'a> {
    mic: &'a Mic,
    channels: usize,
    block: Box<[i16; BLOCK_FRAMES * MAX_CHANNELS]>,
    /// Samples (not frames) filled in `block`.
    filled: usize,
    out: Box<[i16; MAX_BLOCK_SAMPLES]>,
}

impl<'a> Capture<'a> {
    /// `channels` is 1 or 2.
    pub fn new(mic: &'a Mic, channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self {
            mic,
            channels,
            block: Box::new([0; BLOCK_FRAMES * MAX_CHANNELS]),
            filled: 0,
            out: Box::new([0; MAX_BLOCK_SAMPLES]),
        }
    }

    fn block_samples(&self) -> usize {
        BLOCK_FRAMES * self.channels
    }

    /// Captured bytes (s16le interleaved; a trailing odd byte is ignored).
    pub fn write(&mut self, data: &[u8], now: Instant) {
        let mut samples = data.as_chunks::<2>().0.iter();
        loop {
            let size = self.block_samples();
            let dst = &mut self.block[self.filled..size];
            let mut n = 0;
            for (d, s) in dst.iter_mut().zip(samples.by_ref()) {
                *d = i16::from_le_bytes(*s);
                n += 1;
            }
            self.filled += n;
            if self.filled < size {
                return;
            }
            self.complete(now);
        }
    }

    /// `frames` frames of silence (WASAPI `AUDCLNT_BUFFERFLAGS_SILENT`).
    pub fn write_silence(&mut self, frames: usize, now: Instant) {
        let mut left = frames * self.channels;
        while left > 0 {
            let size = self.block_samples();
            let n = left.min(size - self.filled);
            self.block[self.filled..self.filled + n].fill(0);
            self.filled += n;
            left -= n;
            if self.filled == size {
                self.complete(now);
            }
        }
    }

    /// A full block: Python's `capture` callback body.
    fn complete(&mut self, now: Instant) {
        let size = self.block_samples();
        self.filled = 0;
        self.mic.captured.fetch_add(1, Ordering::Relaxed);
        // No microphone data leaves the PC without recent call audio.
        let Some(rate) = self.mic.gate(now) else {
            return;
        };
        let n = dsp::downsample_into(&self.block[..size], rate, GAIN, self.channels, &mut self.out[..]);
        let pcm = &self.out[..n];
        let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        self.mic.peak.store(u32::from(peak), Ordering::Relaxed);
        self.mic.push(rate, pcm, now);
    }
}

/// Serial-thread side: turns queued blocks into `PBMIC01!` frames. The
/// sequence starts at 0 for each link (Python `mic_packets`).
pub struct Sender {
    sequence: u64,
    buf: [u8; MAX_BLOCK_SAMPLES * 2],
}

impl Default for Sender {
    fn default() -> Self {
        Self::new()
    }
}

impl Sender {
    pub fn new() -> Self {
        Self {
            sequence: 0,
            buf: [0; MAX_BLOCK_SAMPLES * 2],
        }
    }

    /// The next frame to write, skipping (and counting) blocks older than
    /// 100 ms. Call [`Sender::sent`] once it is written.
    pub fn next_frame(&mut self, mic: &Mic, now: Instant) -> Option<Vec<u8>> {
        loop {
            let block = mic.pop(&mut self.buf)?;
            if now.saturating_duration_since(block.captured) > MAX_AGE {
                mic.stale.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if block.len == 0 {
                continue; // never happens with 960-frame blocks
            }
            return Some(protocol::mic_frame(&self.buf[..block.len], block.rate as u16, self.sequence));
        }
    }

    /// The last frame was written completely.
    pub fn sent(&mut self, mic: &Mic) {
        self.sequence += 1;
        mic.sent.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// Python-style reference: `mic_frame(downsample(block, rate, 1.0, ch), rate, seq)`.
    fn python_frame(block: &[i16], rate: u32, channels: usize, seq: u64) -> Vec<u8> {
        let pcm = dsp::downsample(&bytes(block), rate, GAIN, channels);
        protocol::mic_frame(&pcm, rate as u16, seq)
    }

    fn ramp(n: usize) -> Vec<i16> {
        (0..n as i32).map(|i| ((i * 7919 + 13) % 65536 - 32768) as i16).collect()
    }

    #[test]
    fn gate_follows_call_audio_like_python() {
        let mic = Mic::new();
        let t0 = Instant::now();
        assert_eq!(mic.gate(t0), None, "closed before any call audio");
        mic.on_audio(16000, t0);
        assert_eq!(mic.gate(t0), Some(16000));
        assert_eq!(mic.gate(t0 + CALL_AUDIO_WINDOW), Some(16000), "300 ms is still open");
        assert_eq!(mic.gate(t0 + CALL_AUDIO_WINDOW + Duration::from_millis(1)), None);
        mic.on_audio(8000, t0 + Duration::from_millis(10));
        assert_eq!(mic.gate(t0 + Duration::from_millis(20)), Some(8000));
        // Media resets `last_audio` to 0: closed at once.
        mic.on_audio(0, t0 + Duration::from_millis(30));
        assert_eq!(mic.gate(t0 + Duration::from_millis(30)), None);
        mic.on_audio(8000, t0 + Duration::from_millis(40));
        mic.reset_gate();
        assert_eq!(mic.gate(t0 + Duration::from_millis(40)), None);
    }

    #[test]
    fn nothing_is_queued_outside_calls() {
        let mic = Mic::new();
        let t0 = Instant::now();
        let mut capture = Capture::new(&mic, 1);
        capture.write(&bytes(&ramp(BLOCK_FRAMES * 3)), t0);
        let c = mic.counters();
        assert_eq!((c.captured, c.queued), (3, 0));
        assert_eq!(Sender::new().next_frame(&mic, t0), None);
    }

    #[test]
    fn mono_and_stereo_blocks_match_python_frames() {
        for channels in [1, 2] {
            for rate in [8000u16, 16000] {
                let mic = Mic::new();
                let t0 = Instant::now();
                mic.on_audio(rate, t0);
                let mut capture = Capture::new(&mic, channels);
                let input = ramp(BLOCK_FRAMES * channels * 2);
                // Odd packet sizes, as WASAPI may deliver.
                let data = bytes(&input);
                for chunk in data.chunks(482 * 2) {
                    capture.write(chunk, t0);
                }
                let mut sender = Sender::new();
                let size = BLOCK_FRAMES * channels;
                for (seq, block) in input.chunks(size).enumerate() {
                    let frame = sender.next_frame(&mic, t0).expect("queued block");
                    assert_eq!(frame, python_frame(block, u32::from(rate), channels, seq as u64));
                    sender.sent(&mic);
                }
                assert_eq!(sender.next_frame(&mic, t0), None);
                let c = mic.counters();
                assert_eq!((c.captured, c.queued, c.sent, c.dropped), (2, 2, 2, 0));
            }
        }
    }

    #[test]
    fn partial_block_waits_for_the_rest() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(8000, t0);
        let mut capture = Capture::new(&mic, 1);
        capture.write(&bytes(&[100; BLOCK_FRAMES - 1]), t0);
        assert_eq!(mic.counters().captured, 0);
        capture.write(&bytes(&[100, 7, 7]), t0);
        assert_eq!(mic.counters().captured, 1);
        let frame = Sender::new().next_frame(&mic, t0).unwrap();
        assert_eq!(&frame[8..10], &320u16.to_le_bytes());
        assert!(frame[20..].as_chunks::<2>().0.iter().all(|s| i16::from_le_bytes(*s) == 100));
    }

    #[test]
    fn silence_flag_produces_zero_blocks() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(16000, t0);
        let mut capture = Capture::new(&mic, 2);
        capture.write(&bytes(&[500; 100]), t0);
        capture.write_silence(BLOCK_FRAMES * 2 - 50, t0);
        assert_eq!(mic.counters().captured, 2);
        let mut sender = Sender::new();
        let first = sender.next_frame(&mic, t0).unwrap();
        let mut block = vec![500i16; 100];
        block.resize(BLOCK_FRAMES * 2, 0);
        assert_eq!(first, python_frame(&block, 16000, 2, 0));
        sender.sent(&mic);
        let second = sender.next_frame(&mic, t0).unwrap();
        assert!(second[20..].iter().all(|&b| b == 0));
        assert_eq!(mic.counters().peak, 0);
    }

    #[test]
    fn full_queue_drops_the_newest_block() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(8000, t0);
        let mut capture = Capture::new(&mic, 1);
        for i in 0..7i16 {
            capture.write(&bytes(&[i * 10; BLOCK_FRAMES]), t0);
        }
        let c = mic.counters();
        assert_eq!((c.captured, c.queued, c.dropped), (7, 5, 2));
        let mut sender = Sender::new();
        for i in 0..5i16 {
            let frame = sender.next_frame(&mic, t0).unwrap();
            assert_eq!(&frame[20..22], &(i * 10).to_le_bytes(), "oldest kept, newest dropped");
            sender.sent(&mic);
        }
        assert_eq!(sender.next_frame(&mic, t0), None);
        // Room again.
        capture.write(&bytes(&[77; BLOCK_FRAMES]), t0);
        assert_eq!(&sender.next_frame(&mic, t0).unwrap()[20..22], &77i16.to_le_bytes());
    }

    #[test]
    fn blocks_older_than_100_ms_are_dropped() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(16000, t0);
        let mut capture = Capture::new(&mic, 1);
        capture.write(&bytes(&[1; BLOCK_FRAMES]), t0);
        capture.write(&bytes(&[2; BLOCK_FRAMES]), t0 + Duration::from_millis(20));
        let mut sender = Sender::new();
        // At t0 + 110 ms: the first block is 110 ms old, the second 90 ms.
        let frame = sender.next_frame(&mic, t0 + Duration::from_millis(110)).unwrap();
        assert_eq!(&frame[20..22], &2i16.to_le_bytes());
        assert_eq!(&frame[12..16], &0u32.to_le_bytes(), "stale blocks use no sequence");
        assert_eq!(mic.counters().stale, 1);
        // Exactly 100 ms old is still sent (Python: `> 0.1` drops).
        capture.write(&bytes(&[3; BLOCK_FRAMES]), t0 + Duration::from_millis(200));
        assert!(sender.next_frame(&mic, t0 + Duration::from_millis(300)).is_some());
    }

    #[test]
    fn sequence_counts_sent_frames_and_wraps() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(8000, t0);
        let mut capture = Capture::new(&mic, 1);
        let mut sender = Sender::new();
        sender.sequence = u64::from(u32::MAX);
        for expected in [u32::MAX, 0, 1] {
            capture.write(&bytes(&[5; BLOCK_FRAMES]), t0);
            let frame = sender.next_frame(&mic, t0).unwrap();
            assert_eq!(&frame[12..16], &expected.to_le_bytes());
            sender.sent(&mic);
        }
        // A frame not confirmed as written does not advance the sequence.
        capture.write(&bytes(&[5; BLOCK_FRAMES]), t0);
        capture.write(&bytes(&[5; BLOCK_FRAMES]), t0);
        let a = sender.next_frame(&mic, t0).unwrap();
        let b = sender.next_frame(&mic, t0).unwrap();
        assert_eq!(a[12..16], b[12..16]);
    }

    #[test]
    fn gain_peak_and_clipping_use_the_python_downsample() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(8000, t0);
        let mut capture = Capture::new(&mic, 1);
        capture.write(&bytes(&[-32768; BLOCK_FRAMES]), t0);
        assert_eq!(mic.counters().peak, 32768);
    }

    #[test]
    fn discard_drops_queued_blocks() {
        let mic = Mic::new();
        let t0 = Instant::now();
        mic.on_audio(8000, t0);
        let mut capture = Capture::new(&mic, 1);
        capture.write(&bytes(&[5; BLOCK_FRAMES * 2]), t0);
        mic.discard();
        assert_eq!(Sender::new().next_frame(&mic, t0), None);
    }

    #[test]
    fn concurrent_capture_and_sender_keep_order() {
        use std::sync::Arc;
        let mic = Arc::new(Mic::new());
        let t0 = Instant::now();
        mic.on_audio(16000, t0);
        let total = 2000i16;
        let producer = {
            let mic = Arc::clone(&mic);
            std::thread::spawn(move || {
                let mut capture = Capture::new(&mic, 1);
                let block = [0i16; BLOCK_FRAMES];
                for i in 0..total {
                    let mut data = bytes(&block);
                    data[..2].copy_from_slice(&i.to_le_bytes());
                    capture.write(&data, t0);
                    std::thread::yield_now();
                }
            })
        };
        let mut sender = Sender::new();
        let mut last = -1i16;
        let mut received = 0;
        while !producer.is_finished() || mic.counters().queued > received {
            if let Some(frame) = sender.next_frame(&mic, t0) {
                // Block i averages i with two zeros: first sample round(i / 3).
                let first = i16::from_le_bytes([frame[20], frame[21]]);
                assert!(first >= last, "blocks reordered");
                last = first;
                received += 1;
                sender.sent(&mic);
            }
        }
        producer.join().unwrap();
        let c = mic.counters();
        assert_eq!(c.queued + c.dropped, total as u64);
        assert_eq!(c.sent, c.queued);
    }
}
