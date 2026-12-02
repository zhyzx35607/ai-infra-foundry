use serde::{Deserialize, Serialize};
use std::{collections::HashMap, error::Error, fmt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SketchError(String);

impl fmt::Display for SketchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for SketchError {}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub width: usize,
    pub depth: usize,
    pub capacity: usize,
    pub seed: u64,
}

impl Config {
    pub fn from_error(
        epsilon: f64,
        delta: f64,
        capacity: usize,
        seed: u64,
    ) -> Result<Self, SketchError> {
        if !epsilon.is_finite() || !(0.0..1.0).contains(&epsilon) {
            return Err(SketchError(
                "epsilon must be finite and between zero and one".into(),
            ));
        }
        if !delta.is_finite() || !(0.0..1.0).contains(&delta) {
            return Err(SketchError(
                "delta must be finite and between zero and one".into(),
            ));
        }
        let width = (std::f64::consts::E / epsilon).ceil() as usize;
        let depth = (1.0 / delta).ln().ceil() as usize;
        Self {
            width,
            depth,
            capacity,
            seed,
        }
        .validate()
    }

    pub fn validate(self) -> Result<Self, SketchError> {
        if self.width == 0 || self.depth == 0 || self.capacity == 0 {
            return Err(SketchError(
                "width, depth, and capacity must be positive".into(),
            ));
        }
        if self.width > 1_000_000 || self.depth > 64 || self.capacity > 1_000_000 {
            return Err(SketchError(
                "configuration exceeds supported memory limits".into(),
            ));
        }
        self.width
            .checked_mul(self.depth)
            .ok_or_else(|| SketchError("counter dimensions overflow".into()))?;
        Ok(self)
    }

    pub fn epsilon(self) -> f64 {
        std::f64::consts::E / self.width as f64
    }
    pub fn delta(self) -> f64 {
        (-((self.depth as f64).floor())).exp()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopKEntry {
    pub item: String,
    pub estimate: u64,
    pub lower_bound: u64,
    pub error_bound: u64,
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    count: u64,
    error: u64,
}

#[derive(Debug, Clone)]
pub struct Sketch {
    config: Config,
    rows: Vec<Vec<u64>>,
    candidates: HashMap<String, Candidate>,
    total: u64,
}

impl Sketch {
    pub fn new(config: Config) -> Result<Self, SketchError> {
        let config = config.validate()?;
        Ok(Self {
            config,
            rows: vec![vec![0; config.width]; config.depth],
            candidates: HashMap::with_capacity(config.capacity),
            total: 0,
        })
    }

    pub fn config(&self) -> Config {
        self.config
    }
    pub fn total_weight(&self) -> u64 {
        self.total
    }
    pub fn candidate_count(&self) -> usize {
        self.candidates.len()
    }

    pub fn update(&mut self, item: &str, weight: u64) -> Result<(), SketchError> {
        if weight == 0 {
            return Err(SketchError("update weight must be positive".into()));
        }
        let new_total = self
            .total
            .checked_add(weight)
            .ok_or_else(|| SketchError("total weight overflow".into()))?;
        let positions: Vec<usize> = (0..self.config.depth)
            .map(|row| bucket(item, row, self.config))
            .collect();
        for (row, column) in self.rows.iter().zip(&positions) {
            row[*column]
                .checked_add(weight)
                .ok_or_else(|| SketchError("counter overflow".into()))?;
        }
        self.total = new_total;
        for (row, column) in self.rows.iter_mut().zip(positions) {
            row[column] += weight;
        }
        self.track(item, weight);
        Ok(())
    }

    pub fn estimate(&self, item: &str) -> u64 {
        (0..self.config.depth)
            .map(|row| self.rows[row][bucket(item, row, self.config)])
            .min()
            .unwrap_or(0)
    }

    pub fn merge(&mut self, other: &Self) -> Result<(), SketchError> {
        if self.config != other.config {
            return Err(SketchError(
                "cannot merge sketches with different width, depth, capacity, or seed".into(),
            ));
        }
        let total = self
            .total
            .checked_add(other.total)
            .ok_or_else(|| SketchError("total weight overflow during merge".into()))?;
        for (left, right) in self.rows.iter().flatten().zip(other.rows.iter().flatten()) {
            left.checked_add(*right)
                .ok_or_else(|| SketchError("counter overflow during merge".into()))?;
        }
        for (left, right) in self
            .rows
            .iter_mut()
            .flatten()
            .zip(other.rows.iter().flatten())
        {
            *left += *right;
        }
        self.total = total;
        let mut candidates: Vec<String> = self
            .candidates
            .keys()
            .chain(other.candidates.keys())
            .cloned()
            .collect();
        candidates.sort();
        candidates.dedup();
        let merged: Vec<(String, Candidate)> = candidates
            .into_iter()
            .map(|item| {
                let left = self
                    .candidates
                    .get(&item)
                    .copied()
                    .unwrap_or(Candidate { count: 0, error: 0 });
                let right = other
                    .candidates
                    .get(&item)
                    .copied()
                    .unwrap_or(Candidate { count: 0, error: 0 });
                let candidate = Candidate {
                    count: left
                        .count
                        .saturating_add(right.count)
                        .max(self.estimate(&item)),
                    error: left.error.saturating_add(right.error),
                };
                (item, candidate)
            })
            .collect();
        self.candidates.clear();
        for (item, candidate) in merged {
            if self.candidates.len() < self.config.capacity {
                self.candidates.insert(item, candidate);
            } else if let Some(victim) = self
                .candidates
                .iter()
                .min_by(|(ka, va), (kb, vb)| va.count.cmp(&vb.count).then_with(|| ka.cmp(kb)))
                .map(|(key, _)| key.clone())
            {
                let min_count = self
                    .candidates
                    .remove(&victim)
                    .map(|old| old.count)
                    .unwrap_or(0);
                if candidate.count > min_count || (candidate.count == min_count && item < victim) {
                    self.candidates.insert(item, candidate);
                } else {
                    self.candidates.insert(
                        victim,
                        Candidate {
                            count: min_count,
                            error: min_count,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    pub fn top_k(&self, k: usize) -> Vec<TopKEntry> {
        let mut entries: Vec<TopKEntry> = self
            .candidates
            .keys()
            .map(|item| {
                let candidate = self.candidates[item];
                let estimate = self.estimate(item).max(candidate.count);
                let error_bound = (self.config.epsilon() * self.total as f64).ceil() as u64;
                let error_bound = error_bound.saturating_add(candidate.error);
                TopKEntry {
                    item: item.clone(),
                    estimate,
                    lower_bound: estimate.saturating_sub(error_bound),
                    error_bound,
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            b.estimate
                .cmp(&a.estimate)
                .then_with(|| a.item.cmp(&b.item))
        });
        entries.truncate(k);
        entries
    }

    fn track(&mut self, item: &str, weight: u64) {
        if let Some(current) = self.candidates.get_mut(item) {
            current.count = current.count.saturating_add(weight);
            return;
        }
        if self.candidates.len() < self.config.capacity {
            self.candidates.insert(
                item.to_owned(),
                Candidate {
                    count: weight,
                    error: 0,
                },
            );
            return;
        }
        let victim = self
            .candidates
            .iter()
            .min_by(|(ka, va), (kb, vb)| va.count.cmp(&vb.count).then_with(|| ka.cmp(kb)))
            .map(|(key, _)| key.clone());
        if let Some(victim) = victim {
            let minimum = self
                .candidates
                .remove(&victim)
                .map(|old| old.count)
                .unwrap_or(0);
            if weight > minimum || (weight == minimum && item < victim.as_str()) {
                self.candidates.insert(
                    item.to_owned(),
                    Candidate {
                        count: minimum.saturating_add(weight),
                        error: minimum,
                    },
                );
            } else {
                self.candidates.insert(
                    victim,
                    Candidate {
                        count: minimum,
                        error: 0,
                    },
                );
            }
        }
    }
}

fn bucket(item: &str, row: usize, config: Config) -> usize {
    let mut hash = config.seed ^ (row as u64).wrapping_mul(0x9e3779b97f4a7c15);
    for byte in item.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
        hash ^= hash >> 29;
    }
    hash as usize % config.width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_updates_and_merge_match_single_pass_estimates() {
        let config = Config {
            width: 4096,
            depth: 5,
            capacity: 8,
            seed: 41,
        };
        let mut left = Sketch::new(config).unwrap();
        let mut right = Sketch::new(config).unwrap();
        let mut whole = Sketch::new(config).unwrap();
        for i in 0..1000 {
            let item = format!("key-{}", i % 17);
            let weight = (i % 5 + 1) as u64;
            if i % 2 == 0 {
                left.update(&item, weight).unwrap();
            } else {
                right.update(&item, weight).unwrap();
            }
            whole.update(&item, weight).unwrap();
        }
        left.merge(&right).unwrap();
        for i in 0..17 {
            let key = format!("key-{i}");
            assert_eq!(left.estimate(&key), whole.estimate(&key));
        }
        assert_eq!(left.total_weight(), whole.total_weight());
    }

    #[test]
    fn rejects_incompatible_merge_and_zero_weight() {
        let mut a = Sketch::new(Config {
            width: 16,
            depth: 3,
            capacity: 2,
            seed: 1,
        })
        .unwrap();
        let b = Sketch::new(Config {
            width: 16,
            depth: 3,
            capacity: 2,
            seed: 2,
        })
        .unwrap();
        assert!(a.merge(&b).is_err());
        assert!(a.update("x", 0).is_err());
    }
}
