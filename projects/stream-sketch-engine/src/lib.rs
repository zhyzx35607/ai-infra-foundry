use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SketchError {
    InvalidPrecision(u8),
    InvalidCounterLimit(u64),
    IncompatibleConfiguration,
    InvalidRegisterCount,
    InvalidCounterValue,
}

impl std::fmt::Display for SketchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SketchError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HllConfig {
    pub precision: u8,
    pub seed: u64,
}
impl HllConfig {
    pub fn validate(&self) -> Result<(), SketchError> {
        if !(4..=18).contains(&self.precision) {
            return Err(SketchError::InvalidPrecision(self.precision));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HyperLogLog {
    pub config: HllConfig,
    registers: Vec<u8>,
}
impl HyperLogLog {
    pub fn new(config: HllConfig) -> Result<Self, SketchError> {
        config.validate()?;
        Ok(Self {
            registers: vec![0; 1usize << config.precision],
            config,
        })
    }
    pub fn insert<T: Hash>(&mut self, value: &T) {
        let hash = seeded_hash(value, self.config.seed);
        let index = (hash >> (64 - self.config.precision)) as usize;
        let remainder = hash << self.config.precision;
        let rank =
            (remainder.leading_zeros() + 1).min(64 - u32::from(self.config.precision) + 1) as u8;
        self.registers[index] = self.registers[index].max(rank);
    }
    pub fn estimate(&self) -> f64 {
        let m = self.registers.len() as f64;
        let alpha = match self.registers.len() {
            16 => 0.673,
            32 => 0.697,
            64 => 0.709,
            _ => 0.7213 / (1.0 + 1.079 / m),
        };
        let sum: f64 = self
            .registers
            .iter()
            .map(|r| 2f64.powi(-i32::from(*r)))
            .sum();
        let raw = alpha * m * m / sum;
        let zeros = self.registers.iter().filter(|r| **r == 0).count() as f64;
        if raw <= 2.5 * m && zeros > 0.0 {
            m * (m / zeros).ln()
        } else {
            raw
        }
    }
    pub fn memory_bytes(&self) -> usize {
        self.registers.len()
    }
    pub fn merge(&mut self, other: &Self) -> Result<(), SketchError> {
        if self.config != other.config {
            return Err(SketchError::IncompatibleConfiguration);
        }
        for (left, right) in self.registers.iter_mut().zip(&other.registers) {
            *left = (*left).max(*right);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FrequencyConfig {
    pub width: usize,
    pub depth: usize,
    pub seed: u64,
    pub max_counter: u64,
}
impl FrequencyConfig {
    pub fn validate(&self) -> Result<(), SketchError> {
        if self.width == 0 || self.depth == 0 || self.max_counter == 0 {
            return Err(SketchError::InvalidCounterLimit(self.max_counter));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CountMinSketch {
    pub config: FrequencyConfig,
    counters: Vec<u64>,
}
impl CountMinSketch {
    pub fn new(config: FrequencyConfig) -> Result<Self, SketchError> {
        config.validate()?;
        Ok(Self {
            counters: vec![0; config.width * config.depth],
            config,
        })
    }
    pub fn update<T: Hash>(&mut self, value: &T, count: u64) {
        for row in 0..self.config.depth {
            let index = row * self.config.width
                + bucket(value, self.config.seed, row as u64, self.config.width);
            self.counters[index] = self.counters[index]
                .saturating_add(count)
                .min(self.config.max_counter);
        }
    }
    pub fn estimate<T: Hash>(&self, value: &T) -> u64 {
        (0..self.config.depth)
            .map(|row| {
                self.counters[row * self.config.width
                    + bucket(value, self.config.seed, row as u64, self.config.width)]
            })
            .min()
            .unwrap_or(0)
    }
    pub fn memory_bytes(&self) -> usize {
        self.counters.len() * std::mem::size_of::<u64>()
    }
    pub fn merge(&mut self, other: &Self) -> Result<(), SketchError> {
        if self.config != other.config {
            return Err(SketchError::IncompatibleConfiguration);
        }
        for (left, right) in self.counters.iter_mut().zip(&other.counters) {
            *left = left.saturating_add(*right).min(self.config.max_counter);
        }
        Ok(())
    }
}

fn seeded_hash<T: Hash>(value: &T, seed: u64) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    seed.hash(&mut hasher);
    value.hash(&mut hasher);
    hasher.finish()
}
fn bucket<T: Hash>(value: &T, seed: u64, row: u64, width: usize) -> usize {
    (seeded_hash(value, seed ^ row.wrapping_mul(0x9e3779b97f4a7c15)) as usize) % width
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Add { key: String, count: u64 },
    Distinct { key: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayReport {
    pub mode: String,
    pub events: usize,
    pub exact_distinct: usize,
    pub distinct_estimate: f64,
    pub absolute_error: f64,
    pub frequency_estimates: BTreeMap<String, u64>,
    pub memory_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Throughput {
    pub events_per_second: u64,
}

pub fn throughput(events: usize, elapsed: std::time::Duration) -> Throughput {
    Throughput {
        events_per_second: (events as f64 / elapsed.as_secs_f64().max(f64::MIN_POSITIVE)) as u64,
    }
}

pub fn replay(
    events: &[Event],
    hll_config: HllConfig,
    frequency_config: FrequencyConfig,
    partitions: usize,
) -> Result<ReplayReport, SketchError> {
    let mut hlls = (0..partitions)
        .map(|_| HyperLogLog::new(hll_config.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut cms = (0..partitions)
        .map(|_| CountMinSketch::new(frequency_config.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut exact = std::collections::HashSet::new();
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    for (i, event) in events.iter().enumerate() {
        let shard = i % partitions;
        match event {
            Event::Add { key, count } => {
                hlls[shard].insert(key);
                cms[shard].update(key, *count);
                exact.insert(key.clone());
                *totals.entry(key.clone()).or_default() += *count;
            }
            Event::Distinct { key } => {
                hlls[shard].insert(key);
                exact.insert(key.clone());
            }
        }
    }
    let mut merged_hll = hlls.remove(0);
    let mut merged_cms = cms.remove(0);
    for hll in hlls {
        merged_hll.merge(&hll)?;
    }
    for sketch in cms {
        merged_cms.merge(&sketch)?;
    }
    let frequency_estimates = totals
        .keys()
        .map(|key| (key.clone(), merged_cms.estimate(key)))
        .collect();
    let estimate = merged_hll.estimate();
    Ok(ReplayReport {
        mode: if partitions == 1 {
            "single"
        } else {
            "partitioned_merged"
        }
        .into(),
        events: events.len(),
        exact_distinct: exact.len(),
        distinct_estimate: estimate,
        absolute_error: (estimate - exact.len() as f64).abs(),
        frequency_estimates,
        memory_bytes: partitions * (merged_hll.memory_bytes() + merged_cms.memory_bytes()),
    })
}

pub fn generated_workload(seed: u64, events: usize, cardinality: usize) -> Vec<Event> {
    let mut state = seed;
    (0..events)
        .map(|i| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let key = format!("k{}", (state as usize) % cardinality.max(1));
            if i % 4 == 0 {
                Event::Distinct { key }
            } else {
                Event::Add {
                    key,
                    count: 1 + (state >> 32) % 5,
                }
            }
        })
        .collect()
}
