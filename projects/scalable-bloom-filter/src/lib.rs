use serde::{Deserialize, Serialize};
use std::fmt;

const FORMAT_VERSION: u32 = 1;
const MAX_SERIALIZED_BYTES: usize = 64 * 1024 * 1024;
const MAX_LAYERS: usize = 64;
const MAX_BITS_PER_LAYER: usize = 512 * 1024 * 1024;

/// Optimal Bloom-filter dimensions rounded up to whole bits and probes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerSizing { pub bit_count: usize, pub probes: u32, pub bytes: usize }

pub fn plan_layer(capacity: usize, false_positive_rate: f64) -> Result<LayerSizing, Error> {
    if capacity == 0 || !false_positive_rate.is_finite() || !(0.0..1.0).contains(&false_positive_rate) {
        return Err(Error::InvalidConfig("capacity must be positive and false-positive rate between zero and one"));
    }
    let bits = -(capacity as f64) * false_positive_rate.ln() / std::f64::consts::LN_2.powi(2);
    if !bits.is_finite() || bits.ceil() > MAX_BITS_PER_LAYER as f64 { return Err(Error::CapacityOverflow); }
    let bit_count = (bits.ceil() as usize).max(8);
    let probes = ((bit_count as f64 / capacity as f64 * std::f64::consts::LN_2).round() as u32).clamp(1, 64);
    Ok(LayerSizing { bit_count, probes, bytes: bit_count.checked_add(7).ok_or(Error::CapacityOverflow)? / 8 })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub initial_capacity: usize,
    pub false_positive_rate: f64,
    pub growth_factor: usize,
    pub tightening_ratio: f64,
    pub seed: u64,
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.initial_capacity == 0 || self.growth_factor < 2 {
            return Err(Error::InvalidConfig("capacity must be positive and growth factor at least two"));
        }
        if !self.false_positive_rate.is_finite() || !(0.0..1.0).contains(&self.false_positive_rate) {
            return Err(Error::InvalidConfig("false-positive rate must be finite and between zero and one"));
        }
        if !self.tightening_ratio.is_finite() || !(0.0..1.0).contains(&self.tightening_ratio) {
            return Err(Error::InvalidConfig("tightening ratio must be finite and between zero and one"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidConfig(&'static str),
    InvalidData(&'static str),
    Incompatible,
    CapacityOverflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) | Self::InvalidData(message) => f.write_str(message),
            Self::Incompatible => f.write_str("filters have incompatible configuration or hash parameters"),
            Self::CapacityOverflow => f.write_str("filter capacity overflow"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Layer {
    pub capacity: usize,
    pub bit_count: usize,
    pub probes: u32,
    pub inserted: usize,
    bits: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScalableBloomFilter {
    version: u32,
    config: Config,
    layers: Vec<Layer>,
}

impl ScalableBloomFilter {
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let mut filter = Self { version: FORMAT_VERSION, config, layers: Vec::new() };
        filter.add_layer()?;
        Ok(filter)
    }

    fn layer_error_rate(&self, index: usize) -> f64 {
        self.config.false_positive_rate * (1.0 - self.config.tightening_ratio)
            * self.config.tightening_ratio.powi(index as i32)
    }

    fn add_layer(&mut self) -> Result<(), Error> {
        let index = self.layers.len();
        let capacity = if index == 0 { self.config.initial_capacity } else {
            self.layers[index - 1].capacity.checked_mul(self.config.growth_factor).ok_or(Error::CapacityOverflow)?
        };
        let error_rate = self.layer_error_rate(index);
        let bit_count_f = -(capacity as f64) * error_rate.ln() / std::f64::consts::LN_2.powi(2);
        if !bit_count_f.is_finite() || bit_count_f > usize::MAX as f64 { return Err(Error::CapacityOverflow); }
        let bit_count = (bit_count_f.ceil() as usize).max(8);
        let probes = ((bit_count as f64 / capacity as f64 * std::f64::consts::LN_2).round() as u32).max(1);
        let byte_count = bit_count.checked_add(7).ok_or(Error::CapacityOverflow)? / 8;
        self.layers.push(Layer { capacity, bit_count, probes, inserted: 0, bits: vec![0; byte_count] });
        Ok(())
    }

    fn hashes(&self, key: &[u8]) -> (u64, u64) {
        fn mix(mut value: u64) -> u64 {
            value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            value ^ (value >> 31)
        }
        let mut first = self.config.seed ^ 0x9e37_79b9_7f4a_7c15;
        let mut second = !self.config.seed ^ 0xd6e8_feb8_6659_fd93;
        for chunk in key.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            let value = u64::from_le_bytes(word) ^ (chunk.len() as u64).rotate_left(48);
            first = mix(first ^ value);
            second = mix(second.wrapping_add(value ^ first));
        }
        (mix(first ^ key.len() as u64), mix(second ^ first) | 1)
    }

    fn has_layer(layer: &Layer, first: u64, second: u64) -> bool {
        (0..layer.probes).all(|i| {
            let bit = first.wrapping_add(u64::from(i).wrapping_mul(second)) % layer.bit_count as u64;
            layer.bits[bit as usize / 8] & (1 << (bit % 8)) != 0
        })
    }

    pub fn insert(&mut self, key: &[u8]) -> Result<(), Error> {
        if self.contains(key) { return Ok(()); }
        let last = self.layers.len() - 1;
        if self.layers[last].inserted >= self.layers[last].capacity {
            self.add_layer()?;
        }
        let index = self.layers.len() - 1;
        let (first, second) = self.hashes(key);
        let layer = &mut self.layers[index];
        for i in 0..layer.probes {
            let bit = first.wrapping_add(u64::from(i).wrapping_mul(second)) % layer.bit_count as u64;
            layer.bits[bit as usize / 8] |= 1 << (bit % 8);
        }
        layer.inserted += 1;
        Ok(())
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        let (first, second) = self.hashes(key);
        self.layers.iter().any(|layer| Self::has_layer(layer, first, second))
    }

    pub fn layers(&self) -> &[Layer] { &self.layers }
    pub fn config(&self) -> &Config { &self.config }
    pub fn estimated_false_positive_rate(&self) -> f64 {
        self.layers.iter().map(|layer| self.layer_error_rate_for_occupancy(layer)).sum::<f64>().min(1.0)
    }
    fn layer_error_rate_for_occupancy(&self, layer: &Layer) -> f64 {
        (1.0 - (-f64::from(layer.probes) * layer.inserted as f64 / layer.bit_count as f64).exp()).powi(layer.probes as i32)
    }
    pub fn estimated_memory_bytes(&self) -> usize { self.layers.iter().map(|layer| layer.bits.len()).sum() }

    pub fn save(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let payload = serde_json::to_vec(self).map_err(|_| Error::InvalidData("serialization failed"))?;
        if payload.len() > MAX_SERIALIZED_BYTES { return Err(Error::InvalidData("serialized filter exceeds size limit")); }
        let checksum = checksum(&payload);
        let mut result = Vec::with_capacity(payload.len() + 16);
        result.extend_from_slice(b"SBF1");
        result.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        result.extend_from_slice(&checksum.to_le_bytes());
        result.extend_from_slice(&payload);
        Ok(result)
    }

    pub fn merge(&mut self, other: &Self) -> Result<(), Error> {
        if self.config != other.config { return Err(Error::Incompatible); }
        let mut merged = self.clone();
        for (index, source) in other.layers.iter().enumerate() {
            while merged.layers.len() <= index { merged.add_layer()?; }
            let target = &mut merged.layers[index];
            if target.capacity != source.capacity || target.bit_count != source.bit_count || target.probes != source.probes {
                return Err(Error::Incompatible);
            }
            for (left, right) in target.bits.iter_mut().zip(&source.bits) { *left |= *right; }
            target.inserted = target.inserted.checked_add(source.inserted).ok_or(Error::CapacityOverflow)?;
        }
        for layer in &merged.layers {
            if layer.inserted > layer.capacity {
                return Err(Error::Incompatible);
            }
        }
        *self = merged;
        Ok(())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 20 || bytes.len() > MAX_SERIALIZED_BYTES + 20 || &bytes[..4] != b"SBF1" {
            return Err(Error::InvalidData("invalid serialized filter header or size"));
        }
        let length = u64::from_le_bytes(bytes[4..12].try_into().unwrap()) as usize;
        let expected = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
        if length != bytes.len() - 20 || checksum(&bytes[20..]) != expected { return Err(Error::InvalidData("serialized filter length or checksum mismatch")); }
        let filter: Self = serde_json::from_slice(&bytes[20..]).map_err(|_| Error::InvalidData("invalid serialized filter"))?;
        filter.validate()?;
        Ok(filter)
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != FORMAT_VERSION { return Err(Error::InvalidData("unsupported filter version")); }
        self.config.validate().map_err(|_| Error::InvalidData("invalid serialized configuration"))?;
        if self.layers.is_empty() || self.layers.len() > MAX_LAYERS { return Err(Error::InvalidData("invalid layer count")); }
        let mut expected_capacity = self.config.initial_capacity;
        for layer in &self.layers {
            if layer.capacity != expected_capacity || layer.inserted > layer.capacity || layer.bit_count == 0 || layer.probes == 0
                || layer.bit_count > MAX_BITS_PER_LAYER || layer.probes > 64
                || layer.bits.len() != layer.bit_count.saturating_add(7) / 8 {
                return Err(Error::InvalidData("invalid serialized layer"));
            }
            expected_capacity = expected_capacity.checked_mul(self.config.growth_factor).ok_or(Error::InvalidData("capacity overflow"))?;
        }
        Ok(())
    }
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a detects accidental corruption; it is not an authentication mechanism.
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Config { Config { initial_capacity: 16, false_positive_rate: 0.02, growth_factor: 2, tightening_ratio: 0.5, seed: 42 } }
    #[test]
    fn scales_roundtrips_and_merges() {
        let mut left = ScalableBloomFilter::new(config()).unwrap();
        let mut right = ScalableBloomFilter::new(config()).unwrap();
        for i in 0..80 { left.insert(format!("left-{i}").as_bytes()).unwrap(); }
        for i in 0..1 { right.insert(format!("right-{i}").as_bytes()).unwrap(); }
        let loaded = ScalableBloomFilter::from_bytes(&left.save().unwrap()).unwrap();
        for i in 0..80 { assert!(loaded.contains(format!("left-{i}").as_bytes())); }
        let mut merge_left = ScalableBloomFilter::new(config()).unwrap();
        let mut merge_right = ScalableBloomFilter::new(config()).unwrap();
        merge_left.insert(b"merge-left").unwrap();
        merge_right.insert(b"merge-right").unwrap();
        merge_left.merge(&merge_right).unwrap();
        assert!(merge_left.contains(b"merge-left"));
        assert!(merge_left.contains(b"merge-right"));
        assert!(left.layers().len() >= 2);
    }
    #[test]
    fn incompatible_configs_rejected() {
        let mut left = ScalableBloomFilter::new(config()).unwrap();
        let mut other_config = config(); other_config.seed += 1;
        let right = ScalableBloomFilter::new(other_config).unwrap();
        assert_eq!(left.merge(&right), Err(Error::Incompatible));
    }

    #[test]
    fn over_capacity_merge_is_rejected_without_mutation() {
        let mut left = ScalableBloomFilter::new(config()).unwrap();
        let mut right = ScalableBloomFilter::new(config()).unwrap();
        for i in 0..16 {
            left.insert(format!("left-{i}").as_bytes()).unwrap();
            right.insert(format!("right-{i}").as_bytes()).unwrap();
        }
        let before = left.clone();
        assert_eq!(left.merge(&right), Err(Error::Incompatible));
        assert_eq!(left, before);
    }

    #[test]
    fn planner_matches_standard_case_and_envelope_detects_corruption() {
        let sizing = plan_layer(1000, 0.01).unwrap();
        assert_eq!(sizing.bit_count, 9_586);
        assert_eq!(sizing.probes, 7);
        assert_eq!(sizing.bytes, 1_199);
        let filter = ScalableBloomFilter::new(config()).unwrap();
        let mut bytes = filter.save().unwrap();
        bytes[20] ^= 1;
        assert!(ScalableBloomFilter::from_bytes(&bytes).is_err());
    }

    #[test]
    fn seeded_empirical_rate_stays_within_documented_tolerance() {
        let mut filter = ScalableBloomFilter::new(Config { initial_capacity: 10_000, false_positive_rate: 0.01, growth_factor: 2, tightening_ratio: 0.5, seed: 7 }).unwrap();
        for i in 0..10_000 { filter.insert(format!("member-{i}").as_bytes()).unwrap(); }
        let false_positives = (0..50_000).filter(|i| filter.contains(format!("absent-{i}").as_bytes())).count();
        let rate = false_positives as f64 / 50_000.0;
        assert!(rate <= 0.015, "rate {rate} exceeded 1% target + 0.5% tolerance");
    }
}
