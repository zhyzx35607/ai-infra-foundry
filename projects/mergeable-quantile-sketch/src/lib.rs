//! A bounded, deterministic quantile summary built from fixed-width bins.
//!
//! The summary stores a bounded ordered set of representative values and their
//! weights. Compaction groups adjacent weighted ranks into a fixed number of
//! slots. Its canonical, value-ordered form makes serialization deterministic.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_BINS: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sketch {
    version: u32,
    width: u8,
    count: u64,
    min: Option<f64>,
    max: Option<f64>,
    bins: BTreeMap<OrderedF64, u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
struct OrderedF64(u64);
impl OrderedF64 {
    fn new(value: f64) -> Self { let bits=value.to_bits(); Self(if bits >> 63 == 1 { !bits } else { bits ^ (1u64 << 63) }) }
    fn value(self) -> f64 { let bits=if self.0 >> 63 == 1 { self.0 ^ (1u64 << 63) } else { !self.0 }; f64::from_bits(bits) }
}

impl Sketch {
    /// Create a summary with `2^width` possible bins. Width must be 1..=16.
    pub fn new(width: u8) -> Result<Self, String> {
        if !(1..=16).contains(&width) { return Err("width must be between 1 and 16".into()); }
        Ok(Self { version: FORMAT_VERSION, width, count: 0, min: None, max: None, bins: BTreeMap::new() })
    }

    pub fn count(&self) -> u64 { self.count }
    pub fn bin_count(&self) -> usize { self.bins.len() }
    pub fn width(&self) -> u8 { self.width }
    pub fn rank_error_bound(&self) -> f64 {
        if self.count == 0 { 0.0 } else { 1.0 / (1u64 << self.width) as f64 + 1.0 / self.count as f64 }
    }

    pub fn insert(&mut self, value: f64) -> Result<(), String> {
        if !value.is_finite() { return Err("observations must be finite".into()); }
        let key = OrderedF64::new(value);
        let next = self.count.checked_add(1).ok_or("observation count overflow")?;
        let bin = self.bins.get(&key).copied().unwrap_or(0).checked_add(1).ok_or("bin count overflow")?;
        self.count = next;
        self.bins.insert(key, bin);
        self.compact();
        self.min = Some(self.min.map_or(value, |v| v.min(value)));
        self.max = Some(self.max.map_or(value, |v| v.max(value)));
        Ok(())
    }

    /// Merge a compatible shard. Counts are combined without approximation.
    pub fn merge(&mut self, other: &Self) -> Result<(), String> {
        self.validate()?;
        other.validate()?;
        if self.version != other.version || self.width != other.width { return Err("incompatible sketch version or width".into()); }
        let count = self.count.checked_add(other.count).ok_or("observation count overflow")?;
        let mut bins = self.bins.clone();
        for (&key, &n) in &other.bins {
            let merged = bins.get(&key).copied().unwrap_or(0).checked_add(n).ok_or("bin count overflow")?;
            bins.insert(key, merged);
        }
        self.count = count;
        self.bins = bins;
        self.min = match (self.min, other.min) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
        self.max = match (self.max, other.max) { (Some(a), Some(b)) => Some(a.max(b)), (a, b) => a.or(b) };
        self.compact();
        Ok(())
    }

    /// Return the approximate value at quantile `q` in [0, 1].
    pub fn quantile(&self, q: f64) -> Result<Option<f64>, String> {
        if !q.is_finite() || !(0.0..=1.0).contains(&q) { return Err("quantile must be between 0 and 1".into()); }
        self.validate()?;
        if self.count == 0 { return Ok(None); }
        if q == 0.0 { return Ok(self.min); }
        if q == 1.0 { return Ok(self.max); }
        let target = ((q * self.count as f64).ceil() as u64).max(1);
        let mut cumulative = 0u64;
        for (&key, &n) in &self.bins {
            cumulative = cumulative.checked_add(n).ok_or("invalid cumulative count")?;
            if cumulative >= target { return Ok(Some(key.value())); }
        }
        Ok(self.max)
    }

    pub fn to_json(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string(self).map_err(|e| e.to_string())
    }

    pub fn from_json(input: &str) -> Result<Self, String> {
        let sketch: Self = serde_json::from_str(input).map_err(|e| format!("invalid summary: {e}"))?;
        sketch.validate()?;
        Ok(sketch)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != FORMAT_VERSION { return Err(format!("unsupported summary version {}", self.version)); }
        if !(1..=16).contains(&self.width) { return Err("invalid width".into()); }
        if self.bins.len() > MAX_BINS { return Err("summary exceeds maximum bin count".into()); }
        if self.bins.keys().any(|k| !k.value().is_finite()) { return Err("non-finite representative".into()); }
        let sum = self.bins.values().try_fold(0u64, |a, &b| a.checked_add(b)).ok_or("bin count overflow")?;
        if sum != self.count { return Err("bin counts do not match observation count".into()); }
        match (self.count, self.min, self.max) {
            (0, None, None) if self.bins.is_empty() => Ok(()),
            (0, _, _) => Err("empty summary has extrema".into()),
            (_, Some(min), Some(max)) if min.is_finite() && max.is_finite() && min <= max => Ok(()),
            _ => Err("nonempty summary requires valid finite extrema".into()),
        }
    }

    fn compact(&mut self) {
        let capacity = 1usize << self.width;
        while self.bins.len() > capacity {
            let entries: Vec<_> = self.bins.iter().map(|(&v,&w)|(v,w)).collect();
            let mut compacted = BTreeMap::new();
            let group = 2;
            for chunk in entries.chunks(group) {
                let weight: u64 = chunk.iter().map(|(_,w)|*w).sum();
                let middle = weight / 2;
                let mut cumulative=0u64; let mut representative=chunk[0].0;
                for &(value,w) in chunk { cumulative += w; if cumulative > middle { representative=value; break; } }
                *compacted.entry(representative).or_insert(0) += weight;
            }
            if compacted.len() >= self.bins.len() { break; }
            self.bins=compacted;
        }
    }
}

/// Exact type-7 empirical quantile, used by the benchmark and CLI tests.
pub fn exact_quantile(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() { return None; }
    let position = q * (sorted.len() - 1) as f64;
    let low = position.floor() as usize;
    let high = position.ceil() as usize;
    Some(sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_are_canonical_and_extrema_duplicates_survive() {
        let values = [-f64::MAX, -1.0, 0.0, 0.0, 0.0, 3.0, f64::MAX];
        let mut a = Sketch::new(12).unwrap();
        let mut b = Sketch::new(12).unwrap();
        let mut c = Sketch::new(12).unwrap();
        for value in &values[..2] { a.insert(*value).unwrap(); }
        for value in &values[2..5] { b.insert(*value).unwrap(); }
        for value in &values[5..] { c.insert(*value).unwrap(); }
        let mut left = a.clone(); left.merge(&b).unwrap(); left.merge(&c).unwrap();
        let mut right = c; right.merge(&b).unwrap(); right.merge(&a).unwrap();
        assert_eq!(left.to_json().unwrap(), right.to_json().unwrap());
        assert_eq!(left.quantile(0.0).unwrap(), Some(-f64::MAX));
        assert_eq!(left.quantile(1.0).unwrap(), Some(f64::MAX));
        assert_eq!(left.count(), 7);
    }

    #[test]
    fn rejects_malformed_incompatible_and_nonfinite_inputs() {
        assert!(Sketch::from_json(r#"{"version":99,"width":4,"count":0,"min":null,"max":null,"bins":{}}"#).is_err());
        assert!(Sketch::from_json(r#"{"version":1,"width":4,"count":2,"min":0.0,"max":1.0,"bins":{"0":1}}"#).is_err());
        assert!(Sketch::from_json(r#"{"version":1,"width":4,"count":0,"min":null,"max":null,"bins":{},"extra":1}"#).is_err());
        let mut a = Sketch::new(5).unwrap(); let b = Sketch::new(6).unwrap();
        assert!(a.merge(&b).is_err());
        assert!(a.insert(f64::NAN).is_err());
    }

    #[test]
    fn bounded_bins_and_quantile_order_hold_for_large_stream() {
        let mut sketch = Sketch::new(8).unwrap();
        for i in 0..100_000 { sketch.insert((i % 997) as f64).unwrap(); }
        assert!(sketch.bin_count() <= 256);
        let values: Vec<_> = (0..=100).map(|i| sketch.quantile(i as f64 / 100.0).unwrap().unwrap()).collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
    }
}
