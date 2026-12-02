use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SharingPolicy {
    Disabled,
    ExactPrefix,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Sequence {
    pub id: String,
    pub arrival: u64,
    pub prompt_tokens: u64,
    pub decode_tokens: u64,
    pub tokens_per_tick: u64,
    pub lifetime: u64,
    #[serde(default)]
    pub shared_prefix: Option<String>,
    #[serde(default)]
    pub shared_prefix_tokens: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub version: u32,
    pub capacity_blocks: u64,
    pub block_tokens: u64,
    pub sharing: SharingPolicy,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Admission {
    Admitted,
    RejectedCapacity,
    RejectedTooLarge,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SequenceOutcome {
    pub id: String,
    pub admission: Admission,
    pub prompt_tokens: u64,
    pub final_tokens: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Metrics {
    pub block_tokens: u64,
    pub sharing: SharingPolicy,
    pub peak_blocks: u64,
    pub final_blocks: u64,
    pub peak_occupied_tokens: u64,
    pub peak_internal_waste_tokens: u64,
    pub allocation_failures: u64,
    pub admitted_sequences: u64,
    pub outcomes: Vec<SequenceOutcome>,
    pub trace: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SimError {
    Invalid(&'static str),
    DuplicateId(String),
    Overflow,
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SimError {}
fn add(a: u64, b: u64) -> Result<u64, SimError> {
    a.checked_add(b).ok_or(SimError::Overflow)
}
fn blocks(tokens: u64, size: u64) -> Result<u64, SimError> {
    if tokens == 0 {
        Ok(0)
    } else {
        Ok(add(tokens, size - 1)? / size)
    }
}

#[derive(Clone)]
struct Active {
    seq: Sequence,
    current: u64,
    allocated: u64,
    end: u64,
    prefix_blocks: u64,
}

/// Replays bounded sequences. At each tick completions happen before growth, then arrivals.
///
/// # Errors
/// Returns an error for invalid configuration, duplicate identifiers, invalid sequences,
/// or arithmetic that exceeds the simulator's integer ranges.
///
/// # Panics
/// Panics only if an internal active-sequence or shared-prefix reference invariant is broken.
#[allow(clippy::too_many_lines)]
pub fn replay(config: &Config, sequences: Vec<Sequence>) -> Result<Metrics, SimError> {
    if config.version != 1 || config.capacity_blocks == 0 || config.block_tokens == 0 {
        return Err(SimError::Invalid(
            "version, capacity, and block size must be valid",
        ));
    }
    let mut ids = BTreeSet::new();
    for seq in &sequences {
        if seq.tokens_per_tick == 0 {
            return Err(SimError::Invalid("tokens_per_tick must be positive"));
        }
        if seq.shared_prefix_tokens > seq.prompt_tokens {
            return Err(SimError::Invalid("shared prefix exceeds prompt"));
        }
        if !ids.insert(seq.id.clone()) {
            return Err(SimError::DuplicateId(seq.id.clone()));
        }
    }
    let mut arrivals = BTreeMap::<u64, Vec<Sequence>>::new();
    for seq in sequences {
        arrivals.entry(seq.arrival).or_default().push(seq);
    }
    let mut active = BTreeMap::<String, Active>::new();
    let mut prefix_refs = BTreeMap::<String, u64>::new();
    let mut outcomes = Vec::<SequenceOutcome>::new();
    let mut trace = Vec::new();
    let (mut used, mut peak, mut waste_peak, mut failures, mut admitted) =
        (0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
    let mut ticks: BTreeSet<u64> = arrivals.keys().copied().collect();
    while let Some(now) = ticks.pop_first() {
        let finished: Vec<String> = active
            .iter()
            .filter(|(_, a)| a.end <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in finished {
            let a = active.remove(&id).expect("selected active sequence");
            let private = a.allocated.saturating_sub(a.prefix_blocks);
            used -= private;
            if let Some(key) = &a.seq.shared_prefix {
                let refs = prefix_refs.get_mut(key).expect("shared prefix reference");
                *refs -= 1;
                if *refs == 0 {
                    prefix_refs.remove(key);
                    used -= a.prefix_blocks;
                }
            }
            trace.push(format!("{now}:complete:{id}"));
        }
        let grow_ids: Vec<String> = active
            .iter()
            .filter(|(_, a)| a.current < a.seq.prompt_tokens + a.seq.decode_tokens && a.end > now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in grow_ids {
            let a = active.get(&id).expect("selected active sequence").clone();
            let goal = add(a.seq.prompt_tokens, a.seq.decode_tokens)?;
            let next = add(a.current, a.seq.tokens_per_tick)?.min(goal);
            let target_blocks = blocks(next, config.block_tokens)?;
            let old_private = a.allocated.saturating_sub(a.prefix_blocks);
            let new_prefix = a.prefix_blocks;
            let new_private = target_blocks.saturating_sub(new_prefix);
            let extra = new_private.saturating_sub(old_private);
            if used.checked_add(extra).ok_or(SimError::Overflow)? > config.capacity_blocks {
                failures = add(failures, 1)?;
                trace.push(format!("{now}:growth_blocked:{id}"));
                let retry = add(now, 1)?;
                if retry < a.end {
                    ticks.insert(retry);
                }
                continue;
            }
            used += extra;
            peak = peak.max(used);
            let item = active.get_mut(&id).expect("selected active sequence");
            item.current = next;
            item.allocated = target_blocks;
            let occupied = used * config.block_tokens;
            let live_tokens = active
                .values()
                .try_fold(0_u64, |total, sequence| add(total, sequence.current))?;
            waste_peak = waste_peak.max(occupied.saturating_sub(live_tokens));
            outcomes
                .iter_mut()
                .find(|o| o.id == id)
                .expect("admitted outcome")
                .final_tokens = next;
            trace.push(format!("{now}:grow:{id}:{next}:{target_blocks}"));
            if next < goal {
                ticks.insert(add(now, 1)?);
            }
        }
        if let Some(mut batch) = arrivals.remove(&now) {
            batch.sort_by(|a, b| a.id.cmp(&b.id));
            for seq in batch {
                let target = blocks(seq.prompt_tokens, config.block_tokens)?;
                let key = if config.sharing == SharingPolicy::ExactPrefix
                    && seq.shared_prefix_tokens > 0
                {
                    seq.shared_prefix.clone()
                } else {
                    None
                };
                let prefix = if key.is_some() {
                    blocks(seq.shared_prefix_tokens, config.block_tokens)?
                } else {
                    0
                };
                let shared_exists = key.as_ref().is_some_and(|k| prefix_refs.contains_key(k));
                let private = target.saturating_sub(prefix);
                let newly_allocated_prefix = if shared_exists { 0 } else { prefix };
                let required = used
                    .checked_add(private)
                    .and_then(|n| n.checked_add(newly_allocated_prefix))
                    .ok_or(SimError::Overflow)?;
                if target > config.capacity_blocks || required > config.capacity_blocks {
                    failures = add(failures, 1)?;
                    outcomes.push(SequenceOutcome {
                        id: seq.id.clone(),
                        admission: if target > config.capacity_blocks {
                            Admission::RejectedTooLarge
                        } else {
                            Admission::RejectedCapacity
                        },
                        prompt_tokens: seq.prompt_tokens,
                        final_tokens: 0,
                    });
                    trace.push(format!("{now}:reject:{}", seq.id));
                    continue;
                }
                if let Some(k) = &key {
                    if shared_exists {
                        *prefix_refs.get_mut(k).expect("checked prefix") += 1;
                    } else {
                        prefix_refs.insert(k.clone(), 1);
                        used += prefix;
                    }
                }
                used += private;
                peak = peak.max(used);
                admitted += 1;
                let generation_ticks = if seq.decode_tokens == 0 {
                    0
                } else {
                    add(seq.decode_tokens, seq.tokens_per_tick - 1)? / seq.tokens_per_tick
                };
                let end = add(
                    now,
                    seq.lifetime
                        .max(1)
                        .max(generation_ticks.saturating_add(u64::from(seq.decode_tokens > 0))),
                )?;
                active.insert(
                    seq.id.clone(),
                    Active {
                        seq: seq.clone(),
                        current: seq.prompt_tokens,
                        allocated: target,
                        end,
                        prefix_blocks: prefix,
                    },
                );
                outcomes.push(SequenceOutcome {
                    id: seq.id.clone(),
                    admission: Admission::Admitted,
                    prompt_tokens: seq.prompt_tokens,
                    final_tokens: seq.prompt_tokens,
                });
                let occupied = used * config.block_tokens;
                let live_tokens = active
                    .values()
                    .try_fold(0_u64, |total, sequence| add(total, sequence.current))?;
                waste_peak = waste_peak.max(occupied.saturating_sub(live_tokens));
                trace.push(format!(
                    "{now}:admit:{}:{}:{target}",
                    seq.id, seq.prompt_tokens
                ));
                if seq.decode_tokens > 0 {
                    ticks.insert(add(now, 1)?);
                }
                ticks.insert(end);
            }
        }
    }
    Ok(Metrics {
        block_tokens: config.block_tokens,
        sharing: config.sharing,
        peak_blocks: peak,
        final_blocks: used,
        peak_occupied_tokens: peak * config.block_tokens,
        peak_internal_waste_tokens: waste_peak,
        allocation_failures: failures,
        admitted_sequences: admitted,
        outcomes,
        trace,
    })
}

/// Deterministic bounded synthetic workload.
#[must_use]
pub fn seeded_workload(seed: u64, count: usize) -> Vec<Sequence> {
    let mut state = seed;
    (0..count)
        .map(|i| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let prompt = 16 + (state >> 32) % 112;
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            Sequence {
                id: format!("s{i:06}"),
                arrival: (i as u64) * 2,
                prompt_tokens: prompt,
                decode_tokens: 8 + (state >> 32) % 80,
                tokens_per_tick: 1 + (state >> 40) % 8,
                lifetime: 12 + (state >> 48) % 32,
                shared_prefix: (i % 3 == 1).then(|| "system-prefix".to_string()),
                shared_prefix_tokens: if i % 3 == 1 { 8 } else { 0 },
            }
        })
        .collect()
}
