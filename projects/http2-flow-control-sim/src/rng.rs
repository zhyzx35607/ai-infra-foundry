//! Small, stable seeded random number generator for reproducible workloads.

/// SplitMix64 generator whose sequence is stable across Rust versions.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    /// Creates a generator starting from `seed`.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Returns the next value in the SplitMix64 sequence.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    /// Samples uniformly from the inclusive range `[min, max]`.
    ///
    /// Panics if `min > max`.
    pub fn range_inclusive(&mut self, min: u64, max: u64) -> u64 {
        assert!(min <= max, "range minimum must not exceed maximum");
        let span = max.wrapping_sub(min).wrapping_add(1);
        if span == 0 {
            return self.next_u64();
        }

        // Reject the short prefix that would make modulo reduction biased.
        let threshold = span.wrapping_neg() % span;
        loop {
            let value = self.next_u64();
            if value >= threshold {
                return min + value % span;
            }
        }
    }

    /// Returns true with probability `p / 1000`.
    ///
    /// `p` must be in `0..=1000`.
    pub fn chance_per_mille(&mut self, p: u16) -> bool {
        assert!(p <= 1000, "per-mille probability must not exceed 1000");
        self.range_inclusive(0, 999) < u64::from(p)
    }
}

#[cfg(test)]
mod tests {
    use super::Rng;

    #[test]
    fn sequence_and_sampling_are_seed_reproducible() {
        let mut first = Rng::new(0);
        let mut replay = Rng::new(0);
        assert_eq!(first.next_u64(), 0xe220_a839_7b1d_cdaf);
        assert_eq!(replay.next_u64(), 0xe220_a839_7b1d_cdaf);
        assert_eq!(first.next_u64(), replay.next_u64());
        assert_eq!(first.range_inclusive(4, 19), replay.range_inclusive(4, 19));
    }

    #[test]
    fn inclusive_ranges_and_probability_boundaries_are_respected() {
        let mut rng = Rng::new(23);
        assert_eq!(rng.range_inclusive(7, 7), 7);
        let mut full_range = Rng::new(99);
        let mut raw = Rng::new(99);
        assert_eq!(full_range.range_inclusive(0, u64::MAX), raw.next_u64());
        let mut saw_lower = false;
        let mut saw_upper = false;
        for _ in 0..10_000 {
            let value = rng.range_inclusive(10, 13);
            assert!((10..=13).contains(&value));
            saw_lower |= value == 10;
            saw_upper |= value == 13;
        }
        assert!(saw_lower && saw_upper);
        assert!(!rng.chance_per_mille(0));
        assert!(rng.chance_per_mille(1000));
    }
}
