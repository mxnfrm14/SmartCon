//! Sample-rate helpers for call audio, ported bit-exact from `pc/listen.py`
//! (`call_playback`, `downsample`). Used by the audio engine (Phase 5).

/// Output rate of the PC audio path.
pub const OUTPUT_RATE: u32 = 48_000;

/// Duplicates mono 16-bit PCM at `rate` (8/16 kHz) to stereo 48 kHz
/// (zero-order hold).
pub fn call_playback(pcm: &[u8], rate: u32) -> Vec<u8> {
    let repeat = 2 * (OUTPUT_RATE / rate) as usize;
    let mut out = Vec::with_capacity(pcm.len() / 2 * 2 * repeat);
    for sample in pcm.as_chunks::<2>().0 {
        for _ in 0..repeat {
            out.extend_from_slice(sample);
        }
    }
    out
}

/// Averages groups of 48 kHz samples (all `channels` mixed) down to `rate`,
/// applies `gain` and clips. Rounds half to even, like Python's `round()`.
pub fn downsample(pcm: &[u8], rate: u32, gain: f64, channels: usize) -> Vec<u8> {
    let factor = (OUTPUT_RATE / rate) as usize * channels;
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
        .collect::<Vec<_>>()
        .chunks_exact(factor)
        .flat_map(|group| {
            let sum: i64 = group.iter().map(|&s| i64::from(s)).sum();
            let value = (sum as f64 / factor as f64 * gain).round_ties_even();
            (value.clamp(-32768.0, 32767.0) as i16).to_le_bytes()
        })
        .collect()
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

    #[test]
    fn rounds_half_to_even_like_python() {
        // (1 + 2) / 2 = 1.5 -> 2 ; (2 + 3) / 2 = 2.5 -> 2 (Python round()).
        assert_eq!(downsample(&pcm(&[1, 2, 2, 3]), 24000, 1.0, 1), pcm(&[2, 2]));
    }
}
