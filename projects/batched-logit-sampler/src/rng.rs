//! Counter-based random streams keyed by seed, sequence, step, and draw index.
//!
//! Each sequence-step pair owns its stream, so changing batch order does not
//! change the values consumed by another sequence.

#[derive(Clone, Debug)]
pub struct CounterRng {
    key: u64,
    draw: u64,
}

impl CounterRng {
    /// Creates a stream for one sequence at one generation step.
    #[must_use]
    pub fn new(seed: u64, sequence_id: u64, step: u64) -> Self {
        let key = mix64(seed ^ 0x9e37_79b9_7f4a_7c15);
        let key = mix64(key ^ sequence_id.wrapping_mul(0xd2b7_4407_b1ce_6e93));
        let key = mix64(key ^ step.wrapping_mul(0xca5a_8263_9512_1157));
        Self { key, draw: 0 }
    }

    /// Returns the next 64-bit value in this stream.
    pub fn next_u64(&mut self) -> u64 {
        let counter = self.draw;
        self.draw = self.draw.wrapping_add(1);
        mix64(
            self.key
                .wrapping_add(counter.wrapping_mul(0x9e37_79b9_7f4a_7c15)),
        )
    }

    /// Returns a uniformly distributed `f64` in the half-open interval [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1_u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }
}

fn mix64(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::CounterRng;

    #[test]
    fn streams_are_repeatable_and_sequence_scoped() {
        let mut first = CounterRng::new(20320, 17, 4);
        let mut repeated = CounterRng::new(20320, 17, 4);
        let mut other_sequence = CounterRng::new(20320, 18, 4);

        let draws: Vec<_> = (0..8).map(|_| first.next_u64()).collect();
        let repeated_draws: Vec<_> = (0..8).map(|_| repeated.next_u64()).collect();
        let other_draws: Vec<_> = (0..8).map(|_| other_sequence.next_u64()).collect();

        assert_eq!(draws, repeated_draws);
        assert_ne!(draws, other_draws);

        let uniform = CounterRng::new(20320, 17, 5).next_f64();
        assert!((0.0..1.0).contains(&uniform));
    }
}
