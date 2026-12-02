use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 4] = b"QSK1";
const MAX_CAPACITY: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    capacity: usize,
    seen: u64,
    samples: Vec<(u64, f64)>,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    version: u8,
    capacity: usize,
    seen: u64,
    samples: Vec<(u64, f64)>,
}

impl Sketch {
    pub fn new(capacity: usize) -> Result<Self, String> {
        if capacity == 0 || capacity > MAX_CAPACITY {
            return Err("capacity must be in 1..=1000000".into());
        }
        Ok(Self {
            capacity,
            seen: 0,
            samples: Vec::with_capacity(capacity),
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
        let priority = mix(self.seen ^ value.to_bits().rotate_left(17));
        self.samples.push((priority, value));
        if self.samples.len() > self.capacity {
            let worst = self
                .samples
                .iter()
                .enumerate()
                .max_by_key(|(_, (p, _))| *p)
                .map(|(i, _)| i)
                .unwrap();
            self.samples.swap_remove(worst);
        }
        Ok(())
    }
    pub fn merge(&mut self, other: &Self) -> Result<(), String> {
        if self.capacity != other.capacity {
            return Err("incompatible sketch capacities".into());
        }
        let seen = self
            .seen
            .checked_add(other.seen)
            .ok_or("observation count overflow")?;
        self.samples.extend_from_slice(&other.samples);
        self.samples.sort_by_key(|(p, v)| (*p, v.to_bits()));
        self.samples
            .dedup_by(|a, b| a.0 == b.0 && a.1.to_bits() == b.1.to_bits());
        self.samples.truncate(self.capacity);
        self.seen = seen;
        Ok(())
    }
    pub fn quantile(&self, q: f64) -> Result<Option<f64>, String> {
        if !(0.0..=1.0).contains(&q) {
            return Err("quantile must be in [0,1]".into());
        }
        if self.samples.is_empty() {
            return Ok(None);
        }
        let mut values: Vec<f64> = self.samples.iter().map(|(_, v)| *v).collect();
        values.sort_by(f64::total_cmp);
        let index = ((values.len() - 1) as f64 * q).round() as usize;
        Ok(Some(values[index]))
    }
    pub fn retained_len(&self) -> usize {
        self.samples.len()
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn observations(&self) -> u64 {
        self.seen
    }
    pub fn serialize(&self) -> Vec<u8> {
        let payload = serde_json::to_vec(&Wire {
            version: 1,
            capacity: self.capacity,
            seen: self.seen,
            samples: self.samples.clone(),
        })
        .expect("wire serialization is infallible");
        let mut out = MAGIC.to_vec();
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        out
    }
    pub fn deserialize(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[..4] != MAGIC {
            return Err("invalid sketch header".into());
        }
        let len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        if len > 64 * 1024 * 1024 || bytes.len() != len + 8 {
            return Err("invalid or oversized payload length".into());
        }
        let wire: Wire = serde_json::from_slice(&bytes[8..])
            .map_err(|e| format!("malformed sketch payload: {e}"))?;
        if wire.version != 1 {
            return Err("unsupported sketch version".into());
        }
        let mut sketch = Self::new(wire.capacity)?;
        if wire.samples.len() > wire.capacity
            || wire
                .samples
                .iter()
                .any(|(p, v)| !v.is_finite() || *p == u64::MAX)
            || wire.seen < wire.samples.len() as u64
        {
            return Err("inconsistent sketch state".into());
        }
        sketch.seen = wire.seen;
        sketch.samples = wire.samples;
        Ok(sketch)
    }
}
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_merge_and_roundtrip() {
        let (mut a, mut b) = (Sketch::new(32).unwrap(), Sketch::new(32).unwrap());
        for i in 0..2000 {
            if i % 2 == 0 {
                a.insert(i as f64).unwrap();
            } else {
                b.insert(i as f64).unwrap();
            }
        }
        a.merge(&b).unwrap();
        assert_eq!(a.retained_len(), 32);
        assert_eq!(
            a.serialize(),
            Sketch::deserialize(&a.serialize()).unwrap().serialize()
        );
        assert!(Sketch::deserialize(b"QSK1\0\0\0\0").is_err());
    }
    #[test]
    fn rejects_bad_values_and_config() {
        assert!(Sketch::new(0).is_err());
        let mut s = Sketch::new(4).unwrap();
        assert!(s.insert(f64::NAN).is_err());
        assert!(s.quantile(1.1).is_err());
    }
}
