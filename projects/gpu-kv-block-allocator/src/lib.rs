use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    FirstFit,
    BestFit,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionMode {
    Reject,
    Preempt,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sequence {
    pub id: String,
    pub arrival: u64,
    pub prompt_tokens: u64,
    pub growth_tokens: u64,
    pub duration: u64,
    #[serde(default)]
    pub prefix: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub seed: u64,
    pub block_bytes: u64,
    pub blocks: usize,
    pub sequences: Vec<Sequence>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub seed: u64,
    pub policy: Policy,
    pub admission: AdmissionMode,
    pub capacity_blocks: usize,
    pub peak_allocated_blocks: usize,
    pub peak_reserved_blocks: usize,
    pub peak_internal_waste_bytes: u64,
    pub allocation_failures: u64,
    pub preemptions: u64,
    pub admitted: u64,
    pub completed: u64,
    pub final_free_blocks: usize,
    pub final_reserved_blocks: usize,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Event {
    pub time: u64,
    pub sequence: String,
    pub outcome: String,
    pub reason: String,
}

#[derive(Debug)]
pub struct SimError(pub String);
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}

#[derive(Clone)]
struct Active {
    blocks: Vec<usize>,
    tokens: u64,
    prefix: Option<String>,
    arrival: u64,
}

/// Run a deterministic block allocator simulation.
///
/// # Errors
/// Returns an error when the workload has invalid dimensions or duplicate sequence IDs.
#[allow(clippy::too_many_lines)]
pub fn simulate(
    w: &Workload,
    policy: Policy,
    admission: AdmissionMode,
) -> Result<Report, SimError> {
    if w.block_bytes == 0 || w.blocks == 0 {
        return Err(SimError("block_bytes and blocks must be positive".into()));
    }
    let mut seqs = w.sequences.clone();
    seqs.sort_by(|a, b| (a.arrival, &a.id).cmp(&(b.arrival, &b.id)));
    let mut ids = BTreeSet::new();
    for s in &seqs {
        if s.id.is_empty() || !ids.insert(s.id.clone()) {
            return Err(SimError("sequence ids must be unique and non-empty".into()));
        }
    }
    let mut owners: Vec<BTreeSet<String>> = vec![BTreeSet::new(); w.blocks];
    let mut active: BTreeMap<String, Active> = BTreeMap::new();
    let mut events = Vec::new();
    let mut failures = 0;
    let mut preemptions = 0;
    let mut admitted = 0;
    let mut completed = 0;
    let mut peak = 0;
    let mut peak_reserved = 0;
    let mut waste = 0;
    let mut timeline: Vec<(u64, u8, String)> = Vec::new();
    for s in &seqs {
        timeline.push((s.arrival, 1, s.id.clone()));
        timeline.push((s.arrival.saturating_add(s.duration), 0, s.id.clone()));
    }
    timeline.sort();
    let by_id: BTreeMap<String, Sequence> = seqs.into_iter().map(|s| (s.id.clone(), s)).collect();
    for (time, kind, id) in timeline {
        if kind == 0 {
            if active.contains_key(&id) {
                release(&id, &mut active, &mut owners);
                completed += 1;
                events.push(Event {
                    time,
                    sequence: id,
                    outcome: "released".into(),
                    reason: "completed".into(),
                });
            }
            continue;
        }
        let s = &by_id[&id];
        let shared: Vec<usize> = s
            .prefix
            .as_ref()
            .and_then(|p| {
                active
                    .values()
                    .find(|a| a.prefix.as_ref() == Some(p))
                    .map(|a| a.blocks.clone())
            })
            .unwrap_or_default();
        let tokens = s.prompt_tokens.saturating_add(s.growth_tokens);
        let need = usize::try_from(tokens.saturating_add(w.block_bytes - 1) / w.block_bytes)
            .unwrap_or(usize::MAX);
        let extra = need.saturating_sub(shared.len());
        let mut allocated = allocate(&owners, extra, policy);
        if allocated.is_none() && admission == AdmissionMode::Preempt {
            let mut victims: Vec<_> = active
                .iter()
                .filter(|(k, _)| **k != id)
                .map(|(k, a)| (a.arrival, k.clone()))
                .collect();
            victims.sort();
            for (_, victim) in victims {
                release(&victim, &mut active, &mut owners);
                preemptions += 1;
                events.push(Event {
                    time,
                    sequence: victim,
                    outcome: "preempted".into(),
                    reason: "capacity_pressure".into(),
                });
                allocated = allocate(&owners, extra, policy);
                if allocated.is_some() {
                    break;
                }
            }
        }
        if let Some(mut new_blocks) = allocated {
            let mut blocks = shared;
            for b in &new_blocks {
                owners[*b].insert(id.clone());
            }
            blocks.append(&mut new_blocks);
            blocks.sort_unstable();
            // Shared blocks gain a reference to this sequence.
            for b in &blocks {
                owners[*b].insert(id.clone());
            }
            active.insert(
                id.clone(),
                Active {
                    blocks,
                    tokens,
                    prefix: s.prefix.clone(),
                    arrival: time,
                },
            );
            admitted += 1;
            events.push(Event {
                time,
                sequence: id,
                outcome: "admitted".into(),
                reason: "capacity_available".into(),
            });
        } else {
            failures += 1;
            events.push(Event {
                time,
                sequence: id,
                outcome: "rejected".into(),
                reason: "insufficient_contiguous_blocks".into(),
            });
        }
        let used = owners.iter().filter(|o| !o.is_empty()).count();
        peak = peak.max(used);
        peak_reserved = peak_reserved.max(used);
        waste = waste.max(
            (used as u64).saturating_mul(w.block_bytes).saturating_sub(
                active
                    .values()
                    .map(|a| a.tokens.saturating_mul(w.block_bytes))
                    .sum::<u64>(),
            ),
        );
    }
    let reserved = owners.iter().filter(|o| !o.is_empty()).count();
    if reserved + owners.iter().filter(|o| o.is_empty()).count() != w.blocks {
        return Err(SimError("block conservation invariant failed".into()));
    }
    Ok(Report {
        seed: w.seed,
        policy,
        admission,
        capacity_blocks: w.blocks,
        peak_allocated_blocks: peak,
        peak_reserved_blocks: peak_reserved,
        peak_internal_waste_bytes: waste,
        allocation_failures: failures,
        preemptions,
        admitted,
        completed,
        final_free_blocks: w.blocks - reserved,
        final_reserved_blocks: reserved,
        events,
    })
}

fn allocate(owners: &[BTreeSet<String>], count: usize, policy: Policy) -> Option<Vec<usize>> {
    if count == 0 {
        return Some(Vec::new());
    }
    let free: Vec<_> = owners
        .iter()
        .enumerate()
        .filter_map(|(i, o)| o.is_empty().then_some(i))
        .collect();
    let mut runs = Vec::new();
    let mut start = None;
    let mut prev = 0;
    for i in free {
        if start.is_none() || i != prev + 1 {
            if let Some(s) = start {
                runs.push((s, prev - s + 1));
            }
            start = Some(i);
        }
        prev = i;
    }
    if let Some(s) = start {
        runs.push((s, prev - s + 1));
    }
    let choice = match policy {
        Policy::FirstFit => runs.iter().find(|(_, n)| *n >= count).copied(),
        Policy::BestFit => runs
            .iter()
            .filter(|(_, n)| *n >= count)
            .min_by_key(|(_, n)| *n)
            .copied(),
    }?;
    Some((choice.0..choice.0 + count).collect())
}
fn release(id: &str, active: &mut BTreeMap<String, Active>, owners: &mut [BTreeSet<String>]) {
    if let Some(a) = active.remove(id) {
        for b in a.blocks {
            owners[b].remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_conservation_and_prefix_refs() {
        let w = Workload {
            seed: 7,
            block_bytes: 16,
            blocks: 8,
            sequences: vec![
                Sequence {
                    id: "a".into(),
                    arrival: 0,
                    prompt_tokens: 16,
                    growth_tokens: 0,
                    duration: 2,
                    prefix: Some("p".into()),
                },
                Sequence {
                    id: "b".into(),
                    arrival: 1,
                    prompt_tokens: 16,
                    growth_tokens: 0,
                    duration: 2,
                    prefix: Some("p".into()),
                },
            ],
        };
        let a = simulate(&w, Policy::FirstFit, AdmissionMode::Reject).unwrap();
        let b = simulate(&w, Policy::FirstFit, AdmissionMode::Reject).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert_eq!(a.final_free_blocks + a.final_reserved_blocks, 8);
        assert_eq!(a.peak_allocated_blocks, 1);
    }
}
