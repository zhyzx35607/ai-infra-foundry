use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub id: String,
    pub min_key: u64,
    pub max_key: u64,
    pub bytes: u64,
    pub tombstone_bytes: u64,
    #[serde(default)]
    pub age: u64,
}

impl Segment {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("segment id must not be empty".into());
        }
        if self.min_key > self.max_key {
            return Err(format!("segment {} has inverted key range", self.id));
        }
        if self.bytes == 0 {
            return Err(format!("segment {} must have positive bytes", self.id));
        }
        if self.tombstone_bytes > self.bytes {
            return Err(format!(
                "segment {} tombstone bytes exceed total bytes",
                self.id
            ));
        }
        Ok(())
    }
    pub fn tombstone_ratio(&self) -> f64 {
        self.tombstone_bytes as f64 / self.bytes as f64
    }
    pub fn overlaps(&self, other: &Self) -> bool {
        self.min_key <= other.max_key && other.min_key <= self.max_key
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub number: u32,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub levels: Vec<Level>,
}

impl Metadata {
    pub fn validate(&self) -> Result<(), String> {
        let mut levels = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for level in &self.levels {
            if !levels.insert(level.number) {
                return Err(format!("duplicate level {}", level.number));
            }
            for segment in &level.segments {
                segment.validate()?;
                if !ids.insert(segment.id.as_str()) {
                    return Err(format!("duplicate segment id {}", segment.id));
                }
            }
            if level.number > 0 {
                let mut ranges: Vec<_> = level.segments.iter().collect();
                ranges.sort_by_key(|s| (s.min_key, s.max_key, &s.id));
                if ranges.windows(2).any(|pair| pair[0].overlaps(pair[1])) {
                    return Err(format!("segments overlap within level {}", level.number));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    SizeTiered,
    Leveled,
    TombstoneFirst,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub byte_budget: u64,
    pub max_concurrent: usize,
    pub starvation_limit: u64,
    #[serde(default = "default_reclaim")]
    pub tombstone_reclaim_percent: u8,
    #[serde(default = "default_fanout")]
    pub fanout: usize,
    #[serde(default)]
    pub level_capacities: BTreeMap<u32, u64>,
}
fn default_fanout() -> usize {
    4
}
fn default_reclaim() -> u8 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub source_level: u32,
    pub target_level: u32,
    pub input_segments: Vec<String>,
    pub input_bytes: u64,
    pub overlap_bytes: u64,
    pub estimated_read_bytes: u64,
    pub temporary_space_bytes: u64,
    pub score: u128,
    pub predicted_read_amplification_delta: f64,
    pub predicted_write_amplification: f64,
    pub reclaimed_bytes: u64,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub policy: Policy,
    pub decisions: Vec<Decision>,
    pub bytes_scheduled: u64,
    pub read_amplification_delta: f64,
    pub write_amplification: f64,
    pub reclaimed_bytes: u64,
    pub space_amplification: f64,
    pub temporary_space_bytes: u64,
    pub estimated_read_bytes: u64,
}

#[derive(Debug, Clone)]
struct Candidate {
    source: u32,
    target: u32,
    inputs: Vec<Segment>,
    overlap: Vec<Segment>,
    bytes: u64,
    overlap_bytes: u64,
    tombstones: u64,
    score: u128,
}

fn sum_bytes<'a>(mut segments: impl Iterator<Item = &'a Segment>) -> Option<u64> {
    segments.try_fold(0u64, |sum, s| sum.checked_add(s.bytes))
}

pub fn plan(metadata: &Metadata, config: &Config, policy: Policy) -> Result<Plan, String> {
    metadata.validate()?;
    if config.byte_budget == 0 {
        return Err("byte_budget must be positive".into());
    }
    if config.max_concurrent == 0 {
        return Err("max_concurrent must be positive".into());
    }
    if config.fanout == 0 {
        return Err("fanout must be positive".into());
    }
    if config
        .level_capacities
        .values()
        .any(|capacity| *capacity == 0)
    {
        return Err("level capacities must be positive".into());
    }
    if config.tombstone_reclaim_percent > 100 {
        return Err("tombstone_reclaim_percent must be at most 100".into());
    }
    let by_level: BTreeMap<u32, &Level> = metadata.levels.iter().map(|l| (l.number, l)).collect();
    let mut candidates = Vec::new();
    for level in &metadata.levels {
        if level.segments.is_empty() {
            continue;
        }
        let target_num = level.number.checked_add(1).ok_or("level number overflow")?;
        let target = by_level.get(&target_num).copied();
        let mut ordered = level.segments.clone();
        ordered.sort_by(|a, b| (a.min_key, a.max_key, &a.id).cmp(&(b.min_key, b.max_key, &b.id)));
        let batch_size = if policy == Policy::SizeTiered {
            config.fanout
        } else {
            1
        };
        for group in ordered.chunks(batch_size) {
            let segment = &group[0];
            let group_min = group
                .iter()
                .map(|s| s.min_key)
                .min()
                .unwrap_or(segment.min_key);
            let group_max = group
                .iter()
                .map(|s| s.max_key)
                .max()
                .unwrap_or(segment.max_key);
            let overlap: Vec<Segment> = target
                .into_iter()
                .flat_map(|l| l.segments.iter())
                .filter(|s| group_min <= s.max_key && s.min_key <= group_max)
                .cloned()
                .collect();
            let mut inputs = group.to_vec();
            inputs.extend(overlap.iter().cloned());
            let bytes = sum_bytes(inputs.iter()).ok_or("candidate byte count overflow")?;
            if bytes > config.byte_budget {
                continue;
            }
            let overlap_bytes: u64 = overlap.iter().map(|s| s.bytes).sum();
            let target_bytes: u64 = target
                .into_iter()
                .flat_map(|l| &l.segments)
                .map(|s| s.bytes)
                .sum();
            if config
                .level_capacities
                .get(&target_num)
                .is_some_and(|capacity| {
                    target_bytes
                        .saturating_sub(overlap_bytes)
                        .saturating_add(bytes)
                        > *capacity
                })
            {
                continue;
            }
            let overlap_bytes = sum_bytes(overlap.iter()).ok_or("overlap byte count overflow")?;
            let tombstones = inputs
                .iter()
                .try_fold(0u64, |sum, s| sum.checked_add(s.tombstone_bytes))
                .ok_or("tombstone count overflow")?;
            let age = segment.age;
            let base = match policy {
                Policy::SizeTiered => {
                    (bytes as u128).saturating_mul(1_000_000) / (1 + overlap.len() as u128)
                }
                Policy::Leveled => {
                    (overlap_bytes as u128).saturating_mul(1_000_000)
                        + (bytes as u128 / (1 + overlap.len() as u128))
                }
                Policy::TombstoneFirst => {
                    (tombstones as u128).saturating_mul(1_000_000) / bytes as u128
                }
            };
            let starvation = (age.min(config.starvation_limit) as u128).saturating_mul(1_000);
            let score = base.saturating_add(starvation);
            candidates.push(Candidate {
                source: level.number,
                target: target_num,
                inputs,
                overlap,
                bytes,
                overlap_bytes,
                tombstones,
                score,
            });
        }
    }
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.inputs[0].id.cmp(&b.inputs[0].id))
    });
    let mut used = BTreeSet::new();
    let mut decisions = Vec::new();
    let mut bytes_scheduled = 0u64;
    for candidate in candidates {
        if decisions.len() >= config.max_concurrent {
            break;
        }
        if candidate.inputs.iter().any(|s| used.contains(&s.id)) {
            continue;
        }
        if bytes_scheduled
            .checked_add(candidate.bytes)
            .is_none_or(|total| total > config.byte_budget)
        {
            continue;
        }
        for segment in &candidate.inputs {
            used.insert(segment.id.clone());
        }
        bytes_scheduled += candidate.bytes;
        let reclaimed = candidate
            .tombstones
            .saturating_mul(config.tombstone_reclaim_percent as u64)
            / 100;
        let read_delta = if candidate.overlap.is_empty() {
            1.0
        } else {
            1.0 / (candidate.overlap.len() as f64 + 1.0)
        };
        let source_bytes: u64 = candidate
            .inputs
            .iter()
            .filter(|s| s.id.starts_with(&format!("l{}-", candidate.source)))
            .map(|s| s.bytes)
            .sum();
        let write_amp = candidate.bytes as f64 / source_bytes.max(1) as f64;
        let estimated_read_bytes = candidate.bytes;
        let mut ids: Vec<_> = candidate.inputs.iter().map(|s| s.id.clone()).collect();
        ids.sort();
        let explanation = format!("policy {:?} score {}; {} overlapping target bytes, {} tombstone bytes, starvation age {} capped at {}", policy, candidate.score, candidate.overlap_bytes, candidate.tombstones, candidate.inputs[0].age, config.starvation_limit);
        decisions.push(Decision {
            source_level: candidate.source,
            target_level: candidate.target,
            input_segments: ids,
            input_bytes: candidate.bytes,
            overlap_bytes: candidate.overlap_bytes,
            estimated_read_bytes,
            temporary_space_bytes: candidate.bytes,
            score: candidate.score,
            predicted_read_amplification_delta: read_delta,
            predicted_write_amplification: write_amp,
            reclaimed_bytes: reclaimed,
            explanation,
        });
    }
    let n = decisions.len().max(1) as f64;
    let read_amplification_delta = decisions
        .iter()
        .map(|d| d.predicted_read_amplification_delta)
        .sum();
    let write_amplification = decisions
        .iter()
        .map(|d| d.predicted_write_amplification)
        .sum::<f64>()
        / n;
    let reclaimed_bytes = decisions.iter().map(|d| d.reclaimed_bytes).sum();
    let estimated_read_bytes = decisions.iter().map(|d| d.estimated_read_bytes).sum();
    let temporary_space_bytes = decisions
        .iter()
        .map(|d| d.temporary_space_bytes)
        .max()
        .unwrap_or(0);
    let live_bytes: u64 = metadata
        .levels
        .iter()
        .flat_map(|l| &l.segments)
        .map(|s| s.bytes)
        .sum();
    Ok(Plan {
        policy,
        decisions,
        bytes_scheduled,
        read_amplification_delta,
        write_amplification,
        reclaimed_bytes,
        space_amplification: live_bytes as f64
            / live_bytes.saturating_sub(reclaimed_bytes).max(1) as f64,
        temporary_space_bytes,
        estimated_read_bytes,
    })
}

pub fn synthetic(seed: u64, segment_count: usize) -> Metadata {
    let mut state = seed.max(1);
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let mut l0 = Vec::new();
    let mut l1 = Vec::new();
    for i in 0..segment_count {
        let start = (i as u64).saturating_mul(100);
        let bytes = 1_000 + next() % 9_000;
        let tombstone_bytes = next() % (bytes / 2 + 1);
        l0.push(Segment {
            id: format!("l0-{i:04}"),
            min_key: start,
            max_key: start + 149,
            bytes,
            tombstone_bytes,
            age: next() % 100,
        });
        let target_start = (i as u64).saturating_mul(200);
        let target_bytes = 2_000 + next() % 12_000;
        let target_tombstones = next() % (target_bytes / 2 + 1);
        l1.push(Segment {
            id: format!("l1-{i:04}"),
            min_key: target_start,
            max_key: target_start + 199,
            bytes: target_bytes,
            tombstone_bytes: target_tombstones,
            age: next() % 100,
        });
    }
    Metadata {
        levels: vec![
            Level {
                number: 0,
                segments: l0,
            },
            Level {
                number: 1,
                segments: l1,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn meta() -> Metadata {
        Metadata {
            levels: vec![
                Level {
                    number: 0,
                    segments: vec![
                        Segment {
                            id: "a".into(),
                            min_key: 0,
                            max_key: 9,
                            bytes: 100,
                            tombstone_bytes: 70,
                            age: 0,
                        },
                        Segment {
                            id: "b".into(),
                            min_key: 20,
                            max_key: 29,
                            bytes: 100,
                            tombstone_bytes: 0,
                            age: 0,
                        },
                    ],
                },
                Level {
                    number: 1,
                    segments: vec![Segment {
                        id: "x".into(),
                        min_key: 5,
                        max_key: 10,
                        bytes: 50,
                        tombstone_bytes: 0,
                        age: 0,
                    }],
                },
            ],
        }
    }
    fn config(budget: u64) -> Config {
        Config {
            byte_budget: budget,
            max_concurrent: 10,
            starvation_limit: 100,
            tombstone_reclaim_percent: 100,
            fanout: 4,
            level_capacities: BTreeMap::new(),
        }
    }
    #[test]
    fn selects_only_overlapping_target_segments() {
        let p = plan(&meta(), &config(1000), Policy::Leveled).unwrap();
        assert!(p.decisions.iter().any(|d| d.input_segments == ["a", "x"]));
        assert!(p.decisions.iter().any(|d| d.input_segments == ["b"]));
    }
    #[test]
    fn enforces_total_byte_budget() {
        let p = plan(&meta(), &config(160), Policy::SizeTiered).unwrap();
        assert!(p.bytes_scheduled <= 160);
    }
    #[test]
    fn tombstone_policy_prioritizes_reclamation() {
        let p = plan(&meta(), &config(1000), Policy::TombstoneFirst).unwrap();
        assert_eq!(p.decisions[0].input_segments, ["a", "x"]);
        assert!(p.decisions[0].reclaimed_bytes > 0);
    }
    #[test]
    fn plans_are_deterministic_and_starvation_is_bounded() {
        let mut m = meta();
        m.levels[0].segments[1].age = u64::MAX;
        let a = plan(&m, &config(1000), Policy::Leveled).unwrap();
        let b = plan(&m, &config(1000), Policy::Leveled).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert!(a.decisions[0].score < u128::MAX);
    }
}
