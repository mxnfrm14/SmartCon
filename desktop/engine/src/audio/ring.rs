//! Preallocated lock-free single-producer/single-consumer ring of 48 kHz
//! stereo s16 frames, between the serial thread (producer) and the WASAPI
//! render thread (consumer).
//!
//! Hand-written rather than `rtrb`: Python's buffer semantics need the
//! *producer* to drop the oldest data (200 ms cap) and to clear the buffer on
//! transitions, while only the consumer may move the read position. Crates
//! like `rtrb` give the read side to the consumer alone. Here the producer
//! publishes a `skip` position instead, and the consumer jumps to it before
//! its next read.
//!
//! Positions are monotonic `u64` frame counters (they never wrap in
//! practice). Each slot is an `AtomicU32` holding one frame, so the whole
//! structure is safe Rust; slot accesses are `Relaxed` and ordered by the
//! `Release`/`Acquire` position stores/loads.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 48 kHz stereo frames kept at most (Python: 38 400 bytes = 200 ms).
pub const CAP_FRAMES: usize = 9_600;
/// Storage size (power of two): the cap plus room for a burst of packets
/// arriving before the consumer applies the next skip.
pub const RING_FRAMES: usize = 16_384;

/// Counters for the stats line (same meaning as Python `underruns`/`overruns`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Render periods that could not be filled entirely (rest is silence).
    pub underruns: u64,
    /// Pushes that went over the cap (oldest data dropped) or found the
    /// storage full (newest data dropped).
    pub overruns: u64,
}

pub struct Ring {
    slots: Box<[AtomicU32]>,
    mask: u64,
    cap: u64,
    /// Next position to write (producer only).
    write: AtomicU64,
    /// Next position to read (consumer only).
    read: AtomicU64,
    /// Producer request: the consumer must not read below this position.
    skip: AtomicU64,
    underruns: AtomicU64,
    overruns: AtomicU64,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new(RING_FRAMES, CAP_FRAMES)
    }
}

impl Ring {
    /// `capacity` must be a power of two and larger than `cap`.
    pub fn new(capacity: usize, cap: usize) -> Self {
        assert!(capacity.is_power_of_two() && cap < capacity);
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            mask: capacity as u64 - 1,
            cap: cap as u64,
            write: AtomicU64::new(0),
            read: AtomicU64::new(0),
            skip: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        }
    }

    // ------------------------------------------------------------ producer

    /// Appends up to `count` frames from `frames`. Over the cap, the oldest
    /// frames are dropped (one overrun per push, like Python). If the
    /// storage itself is full (consumer stalled), the frames that do not fit
    /// are dropped instead, also counted as an overrun.
    pub fn push(&self, frames: impl Iterator<Item = [u8; 4]>, count: usize) {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        let room = self.slots.len() as u64 - (write - read);
        let n = (count as u64).min(room);
        let mut end = write;
        for frame in frames.take(n as usize) {
            self.slots[(end & self.mask) as usize].store(u32::from_le_bytes(frame), Ordering::Relaxed);
            end += 1;
        }
        self.write.store(end, Ordering::Release);
        let start = read.max(self.skip.load(Ordering::Relaxed));
        let over = end - start > self.cap;
        if over {
            self.skip.store(end - self.cap, Ordering::Release);
        }
        if over || n < count as u64 {
            self.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Drops everything queued so far (Python `pending.clear()`).
    pub fn clear(&self) {
        let write = self.write.load(Ordering::Relaxed);
        self.skip.store(write, Ordering::Release);
    }

    // ------------------------------------------------------------ consumer

    /// Fills `out` (whole s16 stereo frames) with queued frames, then silence.
    /// Returns the frames copied; a short fill counts one underrun (Python
    /// semantics, including when nothing is playing). Real-time safe.
    pub fn fill(&self, out: &mut [u8]) -> usize {
        let (frames, _) = out.as_chunks_mut::<4>();
        let read = self
            .read
            .load(Ordering::Relaxed)
            .max(self.skip.load(Ordering::Acquire));
        let available = self.write.load(Ordering::Acquire) - read;
        let n = (frames.len() as u64).min(available) as usize;
        for (i, frame) in frames[..n].iter_mut().enumerate() {
            let slot = &self.slots[((read + i as u64) & self.mask) as usize];
            *frame = slot.load(Ordering::Relaxed).to_le_bytes();
        }
        frames[n..].fill([0; 4]);
        self.read.store(read + n as u64, Ordering::Release);
        if n < frames.len() {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
        n
    }

    /// Drops everything queued (consumer side): used when a stream starts so
    /// it never plays data queued while no output was open.
    pub fn discard(&self) {
        self.read.store(self.write.load(Ordering::Acquire), Ordering::Release);
    }

    // ---------------------------------------------------------------- both

    pub fn counters(&self) -> Counters {
        Counters {
            underruns: self.underruns.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
        }
    }

    /// Frames the consumer would read now (approximate from another thread).
    pub fn queued(&self) -> usize {
        let read = self
            .read
            .load(Ordering::Acquire)
            .max(self.skip.load(Ordering::Acquire));
        self.write.load(Ordering::Acquire).saturating_sub(read) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(values: std::ops::Range<u32>) -> impl Iterator<Item = [u8; 4]> {
        values.map(u32::to_le_bytes)
    }

    fn read(ring: &Ring, n: usize) -> (usize, Vec<u32>) {
        let mut out = vec![0xAAu8; n * 4];
        let copied = ring.fill(&mut out);
        let values = out.as_chunks::<4>().0.iter().map(|f| u32::from_le_bytes(*f)).collect();
        (copied, values)
    }

    #[test]
    fn fifo_then_silence_counts_underrun() {
        let ring = Ring::new(16, 8);
        ring.push(frames(1..4), 3);
        assert_eq!(ring.queued(), 3);
        assert_eq!(read(&ring, 2), (2, vec![1, 2]));
        assert_eq!(ring.counters().underruns, 0);
        assert_eq!(read(&ring, 3), (1, vec![3, 0, 0]));
        assert_eq!(read(&ring, 2), (0, vec![0, 0]));
        assert_eq!(ring.counters(), Counters { underruns: 2, overruns: 0 });
    }

    #[test]
    fn cap_keeps_the_newest_frames_like_python() {
        // Python: pending.extend(x); if len > cap: del pending[:-cap]; overruns += 1
        let ring = Ring::new(16, 8);
        ring.push(frames(0..6), 6);
        assert_eq!(ring.counters().overruns, 0);
        ring.push(frames(6..12), 6);
        assert_eq!(ring.counters().overruns, 1);
        assert_eq!(ring.queued(), 8);
        assert_eq!(read(&ring, 8), (8, (4..12).collect()));
        // Exactly at the cap is not an overrun.
        ring.push(frames(12..20), 8);
        assert_eq!(ring.counters().overruns, 1);
        assert_eq!(read(&ring, 8), (8, (12..20).collect()));
    }

    #[test]
    fn storage_full_drops_newest_when_consumer_is_stalled() {
        let ring = Ring::new(16, 8);
        // Consumer never reads: capped at 8 queued, storage fills after 16.
        ring.push(frames(0..10), 10);
        ring.push(frames(10..16), 6);
        ring.push(frames(16..20), 4); // no room: dropped
        assert_eq!(ring.counters().overruns, 3);
        assert_eq!(read(&ring, 8), (8, (8..16).collect()));
        // Room again once the consumer has read.
        ring.push(frames(20..22), 2);
        assert_eq!(read(&ring, 2), (2, vec![20, 21]));
    }

    #[test]
    fn clear_and_discard_drop_queued_frames() {
        let ring = Ring::new(16, 8);
        ring.push(frames(0..5), 5);
        ring.clear();
        assert_eq!(ring.queued(), 0);
        ring.push(frames(5..7), 2);
        assert_eq!(read(&ring, 2), (2, vec![5, 6]));
        ring.push(frames(7..9), 2);
        ring.discard();
        assert_eq!(read(&ring, 1), (0, vec![0]));
    }

    #[test]
    fn wraps_around_storage() {
        let ring = Ring::new(8, 6);
        for round in 0..10u32 {
            ring.push(frames(round * 5..round * 5 + 5), 5);
            assert_eq!(read(&ring, 5), (5, (round * 5..round * 5 + 5).collect()));
        }
        assert_eq!(ring.counters(), Counters::default());
    }

    #[test]
    fn concurrent_producer_and_consumer_keep_order() {
        use std::sync::Arc;
        let ring = Arc::new(Ring::new(1024, 1000));
        let total = 200_000u32;
        let producer = {
            let ring = Arc::clone(&ring);
            std::thread::spawn(move || {
                let mut next = 1;
                while next <= total {
                    let end = (next + 37).min(total + 1);
                    if ring.queued() < 900 {
                        ring.push(frames(next..end), (end - next) as usize);
                        next = end;
                    } else {
                        std::thread::yield_now();
                    }
                }
            })
        };
        let mut last = 0;
        while last < total {
            let (n, values) = read(&ring, 64);
            for &v in &values[..n] {
                assert_eq!(v, last + 1, "frames reordered or lost");
                last = v;
            }
        }
        producer.join().unwrap();
        assert_eq!(ring.counters().overruns, 0);
    }
}
