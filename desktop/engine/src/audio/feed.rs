//! Producer side of the render path, run on the serial thread for every
//! audio frame (Python `_run_bridge` read loop): transition detection, call
//! voice upsampling and SBC media decoding into the ring.
//!
//! Same rules as Python, per audio frame:
//! - transition = rate change, or more than 300 ms since the previous audio
//!   frame of any kind → the ring is cleared (`pending.clear()`);
//! - media (rate 0): the decoder is reset on a transition or a sequence gap;
//!   a decode error counts one `sbc_errors`, resets the decoder and drops
//!   that frame's output;
//! - the ring keeps at most 200 ms (overruns counted by the ring).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::ring::Ring;
use super::sbc::{MediaDecoder, OUTPUT_FRAME_BYTES};
use crate::dsp;

/// A pause longer than this between audio frames is a transition (Python: 0.3 s).
pub const TRANSITION_GAP: Duration = Duration::from_millis(300);

/// Rate value of media (SBC) frames.
pub const MEDIA_RATE: u16 = 0;

/// Initial capacity of the decoded-media scratch buffer: far more than one
/// A2DP payload (≤ ~12 SBC frames ≈ 1.7k output frames) produces.
const SCRATCH_BYTES: usize = 64 * 1024;

pub struct AudioFeed<D: MediaDecoder> {
    ring: Arc<Ring>,
    decoder: D,
    /// Decoded media of the current frame, reused (no per-frame allocation).
    scratch: Vec<u8>,
    previous_rate: Option<u16>,
    previous_sequence: Option<u32>,
    last_packet: Option<Instant>,
    decode_errors: u64,
}

impl<D: MediaDecoder> AudioFeed<D> {
    pub fn new(ring: Arc<Ring>, decoder: D) -> Self {
        Self {
            ring,
            decoder,
            scratch: Vec::with_capacity(SCRATCH_BYTES),
            previous_rate: None,
            previous_sequence: None,
            last_packet: None,
            decode_errors: 0,
        }
    }

    /// SBC decode errors so far (Python `erreurs_sbc`).
    pub fn decode_errors(&self) -> u64 {
        self.decode_errors
    }

    /// An audio stream was reopened live (device change): drops the queued
    /// audio now and makes the next frame a transition, so the decoder is
    /// reset and nothing from before the change is played.
    pub fn flush(&mut self) {
        self.ring.clear();
        self.previous_rate = None;
        self.previous_sequence = None;
        self.last_packet = None;
    }

    /// One audio frame from the ESP32: `rate` 8000/16000 for call voice
    /// (`payload` = PCM), [`MEDIA_RATE`] for media (`payload` = SBC).
    pub fn on_audio(&mut self, rate: u16, sequence: u32, payload: &[u8], now: Instant) {
        let gap = self
            .previous_sequence
            .is_some_and(|previous| sequence != previous.wrapping_add(1));
        let transition = self.previous_rate != Some(rate)
            || self
                .last_packet
                .is_none_or(|t| now.duration_since(t) > TRANSITION_GAP);
        if transition {
            self.ring.clear();
        }
        self.previous_rate = Some(rate);
        self.previous_sequence = Some(sequence);
        self.last_packet = Some(now);
        match rate {
            MEDIA_RATE => {
                if gap || transition {
                    self.decoder.reset();
                }
                self.scratch.clear();
                if self.decoder.decode(payload, &mut self.scratch).is_err() {
                    self.decode_errors += 1;
                    self.decoder.reset();
                    return;
                }
                let (frames, _) = self.scratch.as_chunks::<OUTPUT_FRAME_BYTES>();
                if !frames.is_empty() {
                    self.ring.push(frames.iter().copied(), frames.len());
                }
            }
            8000 | 16000 => {
                let rate = u32::from(rate);
                self.ring
                    .push(dsp::call_frames(payload, rate), dsp::call_frame_count(payload, rate));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::sbc::DecodeError;
    use super::*;

    /// Test decoder: each payload byte `b` decodes to one frame `[b; 4]`;
    /// byte 0xEE is a decode error. Records resets.
    #[derive(Default)]
    pub(crate) struct FakeDecoder {
        pub resets: usize,
    }

    impl MediaDecoder for FakeDecoder {
        fn decode(&mut self, sbc: &[u8], out: &mut Vec<u8>) -> Result<(), DecodeError> {
            for &b in sbc {
                if b == 0xEE {
                    return Err(DecodeError("bad frame".into()));
                }
                out.extend([b; 4]);
            }
            Ok(())
        }

        fn reset(&mut self) {
            self.resets += 1;
        }
    }

    type Feed = AudioFeed<FakeDecoder>;

    fn feed() -> (Arc<Ring>, Feed) {
        let ring = Arc::new(Ring::default());
        (Arc::clone(&ring), AudioFeed::new(ring, FakeDecoder::default()))
    }

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn drain(ring: &Ring) -> Vec<u8> {
        let mut out = vec![0u8; ring.queued() * 4];
        ring.fill(&mut out);
        out
    }

    fn media(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().flat_map(|&b| [b; 4]).collect()
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn call_voice_is_upsampled_into_the_ring() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        let voice = pcm(&[100, -200]);
        feed.on_audio(16000, 0, &voice, t0);
        assert_eq!(drain(&ring), dsp::call_playback(&voice, 16000));
        feed.on_audio(16000, 1, &voice, t0 + 20 * MS);
        feed.on_audio(16000, 2, &voice, t0 + 40 * MS);
        let mut twice = dsp::call_playback(&voice, 16000);
        twice.extend(dsp::call_playback(&voice, 16000));
        assert_eq!(drain(&ring), twice);
    }

    #[test]
    fn rate_change_clears_pending_audio() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(8000, 0, &pcm(&[1, 2, 3]), t0);
        let wide = pcm(&[7]);
        feed.on_audio(16000, 1, &wide, t0 + 10 * MS);
        assert_eq!(drain(&ring), dsp::call_playback(&wide, 16000));
    }

    #[test]
    fn gap_over_300_ms_clears_but_300_ms_does_not() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        let a = pcm(&[1]);
        let b = pcm(&[2]);
        feed.on_audio(8000, 0, &a, t0);
        feed.on_audio(8000, 1, &b, t0 + TRANSITION_GAP);
        assert_eq!(ring.queued(), 12);
        feed.on_audio(8000, 2, &a, t0 + TRANSITION_GAP * 2 + MS);
        assert_eq!(drain(&ring), dsp::call_playback(&a, 8000));
    }

    #[test]
    fn media_is_decoded_into_the_ring() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, 10, &[1, 2], t0);
        feed.on_audio(MEDIA_RATE, 11, &[3], t0 + 5 * MS);
        assert_eq!(drain(&ring), media(&[1, 2, 3]));
        // First media frame is a transition: one reset, none after.
        assert_eq!(feed.decoder.resets, 1);
        assert_eq!(feed.decode_errors(), 0);
    }

    #[test]
    fn media_rate_change_clears_and_resets() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, 0, &[1, 2], t0);
        // Call starts: media dropped.
        let c = pcm(&[3]);
        feed.on_audio(8000, 1, &c, t0 + 5 * MS);
        assert_eq!(drain(&ring), dsp::call_playback(&c, 8000));
        // Back to media: transition again, buffer cleared, decoder reset.
        feed.on_audio(8000, 2, &c, t0 + 10 * MS);
        feed.on_audio(MEDIA_RATE, 3, &[4], t0 + 15 * MS);
        assert_eq!(drain(&ring), media(&[4]));
        assert_eq!(feed.decoder.resets, 2);
    }

    #[test]
    fn media_pause_over_300_ms_clears_and_resets() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, 0, &[1], t0);
        feed.on_audio(MEDIA_RATE, 1, &[2], t0 + TRANSITION_GAP);
        assert_eq!(feed.decoder.resets, 1);
        assert_eq!(ring.queued(), 2);
        feed.on_audio(MEDIA_RATE, 2, &[3], t0 + TRANSITION_GAP * 2 + MS);
        assert_eq!(feed.decoder.resets, 2);
        assert_eq!(drain(&ring), media(&[3]));
    }

    #[test]
    fn sequence_gap_resets_decoder_but_keeps_buffer() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, u32::MAX, &[1], t0);
        // Wraparound is not a gap.
        feed.on_audio(MEDIA_RATE, 0, &[2], t0 + MS);
        assert_eq!(feed.decoder.resets, 1);
        // 0 -> 2: one frame lost. Python resets the decoder, not the buffer.
        feed.on_audio(MEDIA_RATE, 2, &[3], t0 + 2 * MS);
        assert_eq!(feed.decoder.resets, 2);
        assert_eq!(drain(&ring), media(&[1, 2, 3]));
    }

    #[test]
    fn call_sequence_gap_does_not_touch_the_call_buffer() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        let a = pcm(&[1]);
        feed.on_audio(8000, 0, &a, t0);
        feed.on_audio(8000, 5, &a, t0 + MS);
        assert_eq!(ring.queued(), 12);
        assert_eq!(feed.decoder.resets, 0);
    }

    #[test]
    fn decode_error_counts_resets_and_skips_the_frame() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, 0, &[1], t0);
        // Partial output before the error is discarded with the frame.
        feed.on_audio(MEDIA_RATE, 1, &[2, 0xEE, 3], t0 + MS);
        assert_eq!(feed.decode_errors(), 1);
        assert_eq!(feed.decoder.resets, 2);
        feed.on_audio(MEDIA_RATE, 2, &[4], t0 + 2 * MS);
        // Not a gap nor a transition: no extra reset.
        assert_eq!(feed.decoder.resets, 2);
        assert_eq!(drain(&ring), media(&[1, 4]));
    }

    #[test]
    fn flush_clears_the_ring_and_resets_the_decoder() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        feed.on_audio(MEDIA_RATE, 0, &[1, 2], t0);
        assert_eq!(feed.decoder.resets, 1);
        feed.flush();
        assert_eq!(ring.queued(), 0);
        // Same rate, no gap, no pause: still treated as a transition.
        feed.on_audio(MEDIA_RATE, 1, &[3], t0 + 5 * MS);
        assert_eq!(feed.decoder.resets, 2);
        assert_eq!(drain(&ring), media(&[3]));
    }

    #[test]
    fn sustained_input_is_capped_at_200_ms() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        // 20 ms frames at 16 kHz with no consumer: 10 frames = 200 ms exactly.
        let frame = pcm(&[5; 320]);
        for i in 0..10 {
            feed.on_audio(16000, i, &frame, t0 + 20 * MS * i);
        }
        assert_eq!(ring.queued(), super::super::ring::CAP_FRAMES);
        assert_eq!(ring.counters().overruns, 0);
        feed.on_audio(16000, 10, &frame, t0 + 200 * MS);
        assert_eq!(ring.queued(), super::super::ring::CAP_FRAMES);
        assert_eq!(ring.counters().overruns, 1);
    }

    #[test]
    fn sustained_media_is_capped_at_200_ms() {
        let (ring, mut feed) = feed();
        let t0 = Instant::now();
        let payload = [7u8; 960]; // 960 frames = 20 ms
        for i in 0..10 {
            feed.on_audio(MEDIA_RATE, i, &payload, t0 + 20 * MS * i);
        }
        assert_eq!(ring.counters().overruns, 0);
        feed.on_audio(MEDIA_RATE, 10, &payload, t0 + 200 * MS);
        assert_eq!(ring.queued(), super::super::ring::CAP_FRAMES);
        assert_eq!(ring.counters().overruns, 1);
    }

    /// The real decoder through the feed: the embedded head vector reaches
    /// the ring unchanged (bit-exact with Python, see `sbc::tests`).
    #[test]
    fn real_sbc_decoder_feeds_the_ring() {
        use super::super::sbc::SbcDecoder;
        let ring = Arc::new(Ring::default());
        let mut feed = AudioFeed::new(Arc::clone(&ring), SbcDecoder::new().unwrap());
        let frame = super::super::sbc::tests::first_chunk();
        let t0 = Instant::now();
        for i in 0..4u32 {
            feed.on_audio(MEDIA_RATE, i, frame, t0 + MS * i);
        }
        assert_eq!(feed.decode_errors(), 0);
        assert!(ring.queued() > 0, "nothing decoded");
    }
}
