use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 4] = b"QSK2";
const VERSION: u8 = 2;
const MAX_K: usize = 65_536;
const MAX_LEVELS: usize = 64;
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

/// A deterministic, mergeable KLL-style sketch over finite `f64` values.
///
/// Each level has weight `2^level`. Compaction retains alternating items from
/// a sorted level and promotes them. Its configured rank-error estimate is
/// `min(1, 2 / sqrt(k))`; this is a conservative engineering estimate, not a
/// formal probabilistic guarantee. Merge order is deterministic for a given
/// sequence of merge calls, but KLL merge is not associative bit-for-bit.
#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    k: usize,
    seen: u64,
    levels: Vec<Vec<f64>>,
    compactions: Vec<u64>,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    version: u8,
    k: usize,
    seen: u64,
    levels: Vec<Vec<f64>>,
    compactions: Vec<u64>,
}

impl Sketch {
    pub fn new(k: usize) -> Result<Self, String> {
        if !(8..=MAX_K).contains(&k) {
            return Err("k must be in 8..=65536".into());
        }
        Ok(Self {
            k,
            seen: 0,
            levels: vec![Vec::new()],
            compactions: vec![0],
        })
    }

    pub fn insert(&mut self, value: f64) -> Result<(), String> {
        if !value.is_finite() {
            return Err("sample must be finite".into());
        }
        self.seen = self
            .seen
            .checked_add(1)
            .ok_or("observation count overflow")?;
        self.levels[0].push(value);
        self.compact_from(0);
        Ok(())
    }

    /// Merge compatible summaries, counting every represented observation.
    pub fn merge(&mut self, other: &Self) -> Result<(), String> {
        if self.k != other.k {
            return Err("incompatible sketch parameters".into());
        }
        let seen = self
            .seen
            .checked_add(other.seen)
            .ok_or("observation count overflow")?;
        for level in 0..other.levels.len() {
            self.ensure_level(level);
            self.levels[level].extend_from_slice(&other.levels[level]);
        }
        self.seen = seen;
        for level in 0..self.levels.len() {
            self.compact_from(level);
        }
        Ok(())
    }

    pub fn quantile(&self, q: f64) -> Result<Option<f64>, String> {
        if !q.is_finite() || !(0.0..=1.0).contains(&q) {
            return Err("quantile must be finite and in [0,1]".into());
        }
        let mut weighted = self
            .levels
            .iter()
            .enumerate()
            .flat_map(|(level, values)| values.iter().map(move |value| (*value, 1u64 << level)))
            .collect::<Vec<_>>();
        if weighted.is_empty() {
            return Ok(None);
        }
        weighted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total = weighted
            .iter()
            .map(|(_, weight)| *weight as u128)
            .sum::<u128>();
        let target = (q * total.saturating_sub(1) as f64).round() as u128;
        let mut cumulative = 0u128;
        for (value, weight) in weighted {
            cumulative += weight as u128;
            if cumulative > target {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    pub fn retained_len(&self) -> usize {
        self.levels.iter().map(Vec::len).sum()
    }
    pub fn retained_state_bytes(&self) -> usize {
        self.retained_len() * std::mem::size_of::<f64>()
    }
    pub fn capacity(&self) -> usize {
        self.k
    }
    pub fn observations(&self) -> u64 {
        self.seen
    }
    pub fn rank_error_bound(&self) -> f64 {
        (2.0 / (self.k as f64).sqrt()).min(1.0)
    }

    pub fn serialize(&self) -> Vec<u8> {
        let payload = serde_json::to_vec(&Wire {
            version: VERSION,
            k: self.k,
            seen: self.seen,
            levels: self.levels.clone(),
            compactions: self.compactions.clone(),
        })
        .expect("serializing finite sketch state");
        let mut out = MAGIC.to_vec();
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        out
    }

    pub fn deserialize(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[..4] != MAGIC {
            return Err("invalid sketch header".into());
        }
        let length = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        if length > MAX_PAYLOAD || bytes.len() != length + 8 {
            return Err("invalid or oversized payload length".into());
        }
        let wire: Wire = serde_json::from_slice(&bytes[8..])
            .map_err(|e| format!("malformed sketch payload: {e}"))?;
        if wire.version != VERSION {
            return Err("unsupported sketch version".into());
        }
        if !(8..=MAX_K).contains(&wire.k)
            || wire.levels.is_empty()
            || wire.levels.len() > MAX_LEVELS
            || wire.compactions.len() != wire.levels.len()
            || wire
                .levels
                .iter()
                .any(|level| level.len() > wire.k || level.iter().any(|x| !x.is_finite()))
        {
            return Err("inconsistent sketch state".into());
        }
        let represented = wire
            .levels
            .iter()
            .enumerate()
            .map(|(level, values)| values.len() as u128 * (1u128 << level))
            .sum::<u128>();
        if represented > wire.seen as u128 || (wire.seen == 0 && represented != 0) {
            return Err("inconsistent observation count".into());
        }
        Ok(Self {
            k: wire.k,
            seen: wire.seen,
            levels: wire.levels,
            compactions: wire.compactions,
        })
    }

    fn ensure_level(&mut self, level: usize) {
        while self.levels.len() <= level && self.levels.len() < MAX_LEVELS {
            self.levels.push(Vec::new());
            self.compactions.push(0);
        }
    }

    fn compact_from(&mut self, mut level: usize) {
        while level < self.levels.len() && self.levels[level].len() > self.k {
            self.levels[level].sort_by(f64::total_cmp);
            let odd = self.levels[level].len() % 2;
            let parity = (self.compactions[level] & 1) as usize;
            self.compactions[level] += 1;
            let mut values = std::mem::take(&mut self.levels[level]);
            let leftover = if odd == 1 {
                Some(values.remove(if parity == 0 { 0 } else { values.len() - 1 }))
            } else {
                None
            };
            let promoted = values
                .into_iter()
                .skip(parity)
                .step_by(2)
                .collect::<Vec<_>>();
            if let Some(value) = leftover {
                self.levels[level].push(value);
            }
            if level + 1 < MAX_LEVELS {
                self.ensure_level(level + 1);
                self.levels[level + 1].extend(promoted);
                level += 1;
            } else {
                // With u64 observation counts this level cannot be reached for supported k.
                self.levels[level].extend(promoted);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_merge_roundtrip_and_bounded_state() {
        let (mut left, mut right) = (Sketch::new(128).unwrap(), Sketch::new(128).unwrap());
        for value in 0..100_000 {
            if value % 2 == 0 {
                left.insert(value as f64).unwrap();
            } else {
                right.insert(value as f64).unwrap();
            }
        }
        left.merge(&right).unwrap();
        assert_eq!(left.observations(), 100_000);
        assert!(left.retained_len() < 2_000);
        assert_eq!(
            left.serialize(),
            Sketch::deserialize(&left.serialize()).unwrap().serialize()
        );
        let median = left.quantile(0.5).unwrap().unwrap();
        assert!((median - 49_999.5).abs() < 10_000.0);
    }

    #[test]
    fn validates_domains_and_corrupt_state() {
        assert!(Sketch::new(0).is_err());
        let mut sketch = Sketch::new(64).unwrap();
        assert!(sketch.insert(f64::NAN).is_err());
        assert!(sketch.quantile(1.1).is_err());
        let mut other = Sketch::new(128).unwrap();
        assert!(sketch.merge(&other).is_err());
        other.insert(1.0).unwrap();
        assert!(Sketch::deserialize(&other.serialize()[..10]).is_err());
    }
}
