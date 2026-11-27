//! Sample-rate helpers for call audio, ported bit-exact from `pc/listen.py`
//! (`call_playback`, `downsample`). Used by the audio engine (Phase 5).

/// Output rate of the PC audio path.
pub const OUTPUT_RATE: u32 = 48_000;

/// Number of 48 kHz stereo frames [`call_frames`] produces from `pcm` at
/// `rate`. A trailing odd byte is ignored.
pub fn call_frame_count(pcm: &[u8], rate: u32) -> usize {
    pcm.len() / 2 * (OUTPUT_RATE / rate) as usize
}

/// Zero-order hold of mono 16-bit PCM at `rate` (8/16 kHz) to 48 kHz stereo:
/// each sample becomes `48000 / rate` frames `[sample, sample]`, as
/// little-endian bytes. Allocation-free, so the serial thread feeds the
/// render ring buffer with it directly.
pub fn call_frames(pcm: &[u8], rate: u32) -> impl Iterator<Item = [u8; 4]> + '_ {
    let repeat = (OUTPUT_RATE / rate) as usize;
    pcm.as_chunks::<2>()
        .0
        .iter()
        .flat_map(move |&[lo, hi]| std::iter::repeat_n([lo, hi, lo, hi], repeat))
}

/// Duplicates mono 16-bit PCM at `rate` (8/16 kHz) to stereo 48 kHz
/// (zero-order hold). Bit-exact with Python `call_playback` for even-length
/// input; a trailing odd byte is dropped (Python emits a misaligned partial
/// sample; the parser rejects odd-sized call frames anyway).
pub fn call_playback(pcm: &[u8], rate: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(call_frame_count(pcm, rate) * 4);
    for frame in call_frames(pcm, rate) {
        out.extend_from_slice(&frame);
    }
    out
}

/// Averages groups of 48 kHz samples (all `channels` mixed) down to `rate`,
/// applies `gain` and clips. Rounds half to even, like Python's `round()`.
pub fn downsample(pcm: &[u8], rate: u32, gain: f64, channels: usize) -> Vec<u8> {
    let samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
        .collect();
    let mut out = vec![0i16; downsampled_len(samples.len(), rate, channels)];
    downsample_into(&samples, rate, gain, channels, &mut out);
    out.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Output samples [`downsample_into`] produces from `samples` interleaved
/// 48 kHz samples (a partial trailing group is dropped, like Python).
pub fn downsampled_len(samples: usize, rate: u32, channels: usize) -> usize {
    samples / ((OUTPUT_RATE / rate) as usize * channels)
}

/// Allocation-free [`downsample`] for the capture thread: averages each group
/// of `48000 / rate * channels` interleaved samples into one mono sample of
/// `out`. Returns the samples written (at most `out.len()`).
///
/// Bit-exact with Python: `sum / factor` is a correctly rounded division of
/// exactly representable integers in both languages, then `* gain`, then
/// round half to even and clip.
pub fn downsample_into(samples: &[i16], rate: u32, gain: f64, channels: usize, out: &mut [i16]) -> usize {
    let factor = (OUTPUT_RATE / rate) as usize * channels;
    let mut written = 0;
    for (group, slot) in samples.chunks_exact(factor).zip(out.iter_mut()) {
        let sum: i64 = group.iter().map(|&s| i64::from(s)).sum();
        let value = (sum as f64 / factor as f64 * gain).round_ties_even();
        *slot = value.clamp(-32768.0, 32767.0) as i16;
        written += 1;
    }
    written
}

#[cfg(test)]
mod tests {
    //! Ported from `pc/test_protocol.py`.
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn call_playback_preserves_samples_in_both_channels() {
        for rate in [8000, 16000] {
            let factor = (48000 / rate) as usize;
            let mut expected = vec![1234i16; factor * 2];
            expected.extend(vec![-5678i16; factor * 2]);
            assert_eq!(call_playback(&pcm(&[1234, -5678]), rate), pcm(&expected));
        }
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Bytes produced by running `call_playback` from `pc/listen.py` on
    /// `struct.pack("<6h", 1, -1, 32767, -32768, 0x1234, -2)`.
    #[test]
    fn call_playback_is_bit_exact_with_python() {
        let input = pcm(&[1, -1, 32767, -32768, 0x1234, -2]);
        let python_8k = "010001000100010001000100010001000100010001000100ffffffffffffffffffffffffffffffffffffffffffffffffff7fff7fff7fff7fff7fff7fff7fff7fff7fff7fff7fff7f008000800080008000800080008000800080008000800080341234123412341234123412341234123412341234123412fefffefffefffefffefffefffefffefffefffefffefffeff";
        let python_16k = "010001000100010001000100ffffffffffffffffffffffffff7fff7fff7fff7fff7fff7f008000800080008000800080341234123412341234123412fefffefffefffefffefffeff";
        assert_eq!(call_playback(&input, 8000), unhex(python_8k));
        assert_eq!(call_playback(&input, 16000), unhex(python_16k));
        assert_eq!(call_frame_count(&input, 8000), 36);
        assert_eq!(call_frame_count(&input, 16000), 18);
    }

    /// A full 20 ms frame (320 samples `((i * 7919 + 13) % 65536) - 32768`):
    /// length and FNV-1a of the Python output.
    #[test]
    fn call_playback_full_frame_matches_python() {
        let samples: Vec<i16> = (0..320)
            .map(|i: i32| ((i * 7919 + 13) % 65536 - 32768) as i16)
            .collect();
        let input = pcm(&samples);
        for (rate, len, hash) in [(8000, 7680, 0x1db3_becd), (16000, 3840, 0xb183_fcd1)] {
            let out = call_playback(&input, rate);
            assert_eq!(out.len(), len);
            assert_eq!(crate::protocol::fnv1a(&[out.as_slice()]), hash, "rate {rate}");
        }
    }

    #[test]
    fn call_playback_empty_and_odd_input() {
        assert!(call_playback(&[], 8000).is_empty());
        assert!(call_playback(&[], 16000).is_empty());
        assert_eq!(call_frame_count(&[], 8000), 0);
        // Python output for b"\x01\x02\x03": the even prefix, then the odd
        // byte repeated (misaligned). Rust keeps the even prefix only.
        let odd = [1u8, 2, 3];
        let python_8k = unhex("010201020102010201020102010201020102010201020102030303030303030303030303");
        let python_16k = unhex("010201020102010201020102030303030303");
        assert_eq!(call_playback(&odd, 8000), python_8k[..24]);
        assert_eq!(call_playback(&odd, 16000), python_16k[..12]);
        assert_eq!(call_frame_count(&odd, 8000), 6);
    }

    #[test]
    fn downsample_both_call_rates() {
        for (rate, factor) in [(8000, 6), (16000, 3)] {
            let mut input = vec![1200i16; factor];
            input.extend(vec![-600i16; factor]);
            assert_eq!(downsample(&pcm(&input), rate, 1.0, 1), pcm(&[1200, -600]));
        }
    }

    #[test]
    fn stereo_microphone_mixed_to_mono() {
        let input = pcm(&[1000, 3000, 1000, 3000, 1000, 3000]);
        assert_eq!(downsample(&input, 16000, 1.0, 2), pcm(&[2000]));
    }

    #[test]
    fn gain_clips_without_wrapping() {
        let input = pcm(&[20000, 20000, 20000, -20000, -20000, -20000]);
        assert_eq!(downsample(&input, 16000, 2.0, 1), pcm(&[32767, -32768]));
    }

    /// Golden vectors: hex output of `pc/listen.py` `downsample` (run with
    /// the project venv) for ties, negative values, gain, clipping, stereo
    /// mixing and partial trailing groups.
    #[test]
    fn downsample_is_bit_exact_with_python() {
        let cases: [(&[i16], u32, f64, usize, &str); 9] = [
            (
                &[-3, 0, 0, 0, 0, 0, -9, 0, 0, 0, 0, 0, -15, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 15, 0, 0, 0, 0, 0],
                8000, 1.0, 1, "0000fefffeff000002000200",
            ),
            (
                &[-3, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, -32768, -32768, -32768, -32768, -32768, -32768, 32767, 32767, 32767, 32767, 32767, 32766],
                16000, 1.0, 2, "000002000080ff7f",
            ),
            (&[1, 1, 1, 3, 3, 3, -1, -1, -1, -3, -3, -3, 5, 5, 5], 16000, 0.5, 1, "000002000000feff0200"),
            (
                &[30000, 30000, 30000, 30000, 30000, 30000, 30000, 30000, 30000, 30000, 30000, 30000,
                  -30000, -30000, -30000, -30000, -30000, -30000, -30000, -30000, -30000, -30000, -30000, -30000,
                  1000, -1000, 1000, -1000, 1000, -1000, 1000, -1000, 1000, -1000, 1000, -1000],
                8000, 1.5, 2, "ff7f00800000",
            ),
            (&[100, 200, 300, 400, 500, 600, 7, 8, 9], 8000, 1.0, 1, "5e01"),
            (&[10, 20, 30, 40, 50, 60, 70, 80, 90, 100], 16000, 1.0, 2, "2300"),
            (&[1, 2, 3, 4, 5], 8000, 1.0, 1, ""),
            (&[-12345, 23456, -100, 11111, 22222, -32768], 16000, 3.0, 1, "032b3502"),
            (&[1, 2, 3, 4, 5, 6, -7, -8, -9, -10, -11, -12], 8000, 0.7, 1, "0200f9ff"),
        ];
        for (samples, rate, gain, channels, python) in cases {
            assert_eq!(
                downsample(&pcm(samples), rate, gain, channels),
                unhex(python),
                "{samples:?} rate {rate} gain {gain} channels {channels}"
            );
        }
    }

    /// One 20 ms capture block (960 frames of `((i * 7919 + 13) % 65536) -
    /// 32768`, mono or stereo): output length and FNV-1a of Python
    /// `downsample`, and of `mic_frame(out, rate, 0x1_0000_0003)`.
    #[test]
    fn downsample_full_block_matches_python() {
        let cases = [
            (1, 8000, 1.0, 320, 0x1269_d945, 0xfe4d_9e3f),
            (1, 8000, 2.5, 320, 0xf10d_9cd9, 0x762f_28a9),
            (1, 16000, 1.0, 640, 0xaa96_500a, 0xc814_13e1),
            (1, 16000, 2.5, 640, 0xa0b9_1133, 0x9105_6bfa),
            (2, 8000, 1.0, 320, 0x1689_8784, 0x4c76_62e0),
            (2, 8000, 2.5, 320, 0xd480_2627, 0x7bb4_1cf6),
            (2, 16000, 1.0, 640, 0x9908_3531, 0xbc24_75f7),
            (2, 16000, 2.5, 640, 0xdfe4_52be, 0xeaaf_0c90),
        ];
        for (channels, rate, gain, len, hash, frame_hash) in cases {
            let samples: Vec<i16> = (0..960 * channels as i32)
                .map(|i| ((i * 7919 + 13) % 65536 - 32768) as i16)
                .collect();
            let out = downsample(&pcm(&samples), rate, gain, channels);
            assert_eq!(out.len(), len);
            assert_eq!(crate::protocol::fnv1a(&[out.as_slice()]), hash, "{channels} ch {rate} Hz x{gain}");
            let frame = crate::protocol::mic_frame(&out, rate as u16, 0x1_0000_0003);
            assert_eq!(frame.len(), len + 20);
            assert_eq!(crate::protocol::fnv1a(&[frame.as_slice()]), frame_hash);
            // The allocation-free variant gives the same samples.
            let mut direct = [0i16; 320];
            let n = downsample_into(&samples, rate, gain, channels, &mut direct);
            assert_eq!(pcm(&direct[..n]), out);
        }
    }

    #[test]
    fn downsample_into_respects_output_size() {
        let mut out = [0i16; 1];
        assert_eq!(downsample_into(&[3, 3, 3, 6, 6, 6], 16000, 1.0, 1, &mut out), 1);
        assert_eq!(out, [3]);
        assert_eq!(downsampled_len(1920, 8000, 2), 160);
        assert_eq!(downsampled_len(960, 16000, 1), 320);
    }

    #[test]
    fn rounds_half_to_even_like_python() {
        // (1 + 2) / 2 = 1.5 -> 2 ; (2 + 3) / 2 = 2.5 -> 2 (Python round()).
        assert_eq!(downsample(&pcm(&[1, 2, 2, 3]), 24000, 1.0, 1), pcm(&[2, 2]));
    }
}
