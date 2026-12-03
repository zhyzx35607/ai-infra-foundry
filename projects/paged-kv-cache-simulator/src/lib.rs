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
    pub capacity_blocks: u64,
    pub block_tokens: u64,
    pub sharing: SharingPolicy,
    pub peak_blocks: u64,
    pub final_blocks: u64,
    /// Block capacity reserved at the peak, including unused slots in the final block.
    pub peak_occupied_tokens: u64,
    /// Logical sequence tokens at the peak; shared prefixes are counted for each sequence.
    pub peak_live_tokens: u64,
    /// Distinct resident token slots at the peak; each shared prefix is counted once.
    pub peak_resident_tokens: u64,
    /// Reserved block slots minus distinct resident token slots at the peak.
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

fn multiply(a: u64, b: u64) -> Result<u64, SimError> {
    a.checked_mul(b).ok_or(SimError::Overflow)
}

fn blocks(tokens: u64, size: u64) -> u64 {
    if tokens == 0 {
        0
    } else {
        ceil_div(tokens, size)
    }
}

fn ceil_div(numerator: u64, denominator: u64) -> u64 {
    numerator.div_ceil(denominator)
}

#[derive(Clone)]
struct Active {
    seq: Sequence,
    current: u64,
    goal: u64,
    allocated_blocks: u64,
    end: u64,
    shared_key: Option<String>,
    shared_prefix_blocks: u64,
}

#[derive(Clone, Copy)]
struct PrefixAllocation {
    blocks: u64,
    references: u64,
}

#[derive(Default)]
struct Peaks {
    blocks: u64,
    occupied_tokens: u64,
    live_tokens: u64,
    resident_tokens: u64,
    internal_waste_tokens: u64,
}

fn update_peaks(
    peaks: &mut Peaks,
    used_blocks: u64,
    block_tokens: u64,
    active: &BTreeMap<String, Active>,
    prefixes: &BTreeMap<String, PrefixAllocation>,
) -> Result<(), SimError> {
    let logical_tokens = active
        .values()
        .try_fold(0_u64, |total, sequence| add(total, sequence.current))?;
    let duplicate_prefix_tokens = prefixes.values().try_fold(0_u64, |total, prefix| {
        let duplicate_references = prefix.references.saturating_sub(1);
        let duplicate_tokens =
            multiply(multiply(prefix.blocks, block_tokens)?, duplicate_references)?;
        add(total, duplicate_tokens)
    })?;
    let resident_tokens =
        logical_tokens
            .checked_sub(duplicate_prefix_tokens)
            .ok_or(SimError::Invalid(
                "shared prefix accounting exceeds live tokens",
            ))?;
    let occupied_tokens = multiply(used_blocks, block_tokens)?;

    peaks.blocks = peaks.blocks.max(used_blocks);
    peaks.occupied_tokens = peaks.occupied_tokens.max(occupied_tokens);
    peaks.live_tokens = peaks.live_tokens.max(logical_tokens);
    peaks.resident_tokens = peaks.resident_tokens.max(resident_tokens);
    peaks.internal_waste_tokens = peaks
        .internal_waste_tokens
        .max(occupied_tokens.saturating_sub(resident_tokens));
    Ok(())
}

/// Replays bounded sequences. At each tick completions happen before growth, then arrivals.
///
/// Prefixes are shared only in whole blocks. Sequence IDs determine allocation order for
/// simultaneous arrivals and growth, making capacity-limited results reproducible.
///
/// # Errors
/// Returns an error for invalid configuration, duplicate identifiers, inconsistent shared
/// prefixes, invalid sequences, or arithmetic that exceeds the simulator's integer ranges.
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
    let mut prefix_lengths = BTreeMap::<&str, u64>::new();
    for seq in &sequences {
        if seq.tokens_per_tick == 0 {
            return Err(SimError::Invalid("tokens_per_tick must be positive"));
        }
        if seq.shared_prefix_tokens > seq.prompt_tokens {
            return Err(SimError::Invalid("shared prefix exceeds prompt"));
        }
        if seq.shared_prefix.as_deref().is_some_and(str::is_empty) {
            return Err(SimError::Invalid("shared prefix key must not be empty"));
        }
        if seq.shared_prefix_tokens > 0 {
            let key = seq
                .shared_prefix
                .as_deref()
                .ok_or(SimError::Invalid("shared prefix length requires a key"))?;
            if prefix_lengths
                .insert(key, seq.shared_prefix_tokens)
                .is_some_and(|old| old != seq.shared_prefix_tokens)
            {
                return Err(SimError::Invalid(
                    "shared prefix key has inconsistent token lengths",
                ));
            }
        }
        if !ids.insert(seq.id.clone()) {
            return Err(SimError::DuplicateId(seq.id.clone()));
        }

        add(seq.prompt_tokens, seq.decode_tokens)?;
        let generation_ticks = ceil_div(seq.decode_tokens, seq.tokens_per_tick);
        let generation_duration = if seq.decode_tokens == 0 {
            1
        } else {
            add(generation_ticks, 1)?
        };
        let duration = seq.lifetime.max(1).max(generation_duration);
        add(seq.arrival, duration)?;
    }

    let mut arrivals = BTreeMap::<u64, Vec<Sequence>>::new();
    for seq in sequences {
        arrivals.entry(seq.arrival).or_default().push(seq);
    }
    let mut active = BTreeMap::<String, Active>::new();
    let mut prefixes = BTreeMap::<String, PrefixAllocation>::new();
    let mut outcomes = Vec::<SequenceOutcome>::new();
    let mut outcome_indices = BTreeMap::<String, usize>::new();
    let mut trace = Vec::new();
    let mut peaks = Peaks::default();
    let (mut used_blocks, mut failures, mut admitted) = (0_u64, 0_u64, 0_u64);
    let mut ticks: BTreeSet<u64> = arrivals.keys().copied().collect();

    while let Some(now) = ticks.pop_first() {
        let finished: Vec<String> = active
            .iter()
            .filter(|(_, sequence)| sequence.end <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in finished {
            let sequence = active.remove(&id).expect("selected active sequence");
            let private_blocks = sequence
                .allocated_blocks
                .checked_sub(sequence.shared_prefix_blocks)
                .ok_or(SimError::Invalid("shared prefix exceeds allocated blocks"))?;
            used_blocks = used_blocks
                .checked_sub(private_blocks)
                .ok_or(SimError::Invalid("private block accounting underflow"))?;
            if let Some(key) = sequence.shared_key {
                let release_blocks = {
                    let allocation = prefixes
                        .get_mut(&key)
                        .ok_or(SimError::Invalid("missing shared prefix allocation"))?;
                    allocation.references = allocation
                        .references
                        .checked_sub(1)
                        .ok_or(SimError::Invalid("shared prefix reference underflow"))?;
                    (allocation.references == 0).then_some(allocation.blocks)
                };
                if let Some(blocks_to_release) = release_blocks {
                    prefixes.remove(&key);
                    used_blocks = used_blocks
                        .checked_sub(blocks_to_release)
                        .ok_or(SimError::Invalid("shared block accounting underflow"))?;
                }
            }
            trace.push(format!("{now}:complete:{id}"));
        }

        let grow_ids: Vec<String> = active
            .iter()
            .filter(|(_, sequence)| sequence.current < sequence.goal && sequence.end > now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in grow_ids {
            let sequence = active.get(&id).expect("selected active sequence").clone();
            let next = sequence
                .current
                .saturating_add(sequence.seq.tokens_per_tick)
                .min(sequence.goal);
            let target_blocks = blocks(next, config.block_tokens);
            let private_blocks = sequence
                .allocated_blocks
                .checked_sub(sequence.shared_prefix_blocks)
                .ok_or(SimError::Invalid("shared prefix exceeds allocated blocks"))?;
            let target_private_blocks = target_blocks.saturating_sub(sequence.shared_prefix_blocks);
            let extra_blocks = target_private_blocks.saturating_sub(private_blocks);
            let required_blocks = add(used_blocks, extra_blocks)?;
            if required_blocks > config.capacity_blocks {
                failures = add(failures, 1)?;
                trace.push(format!("{now}:growth_blocked:{id}"));
                let retry = add(now, 1)?;
                if retry < sequence.end {
                    ticks.insert(retry);
                }
                continue;
            }

            used_blocks = required_blocks;
            let item = active.get_mut(&id).expect("selected active sequence");
            item.current = next;
            item.allocated_blocks = target_blocks;
            let outcome_index = *outcome_indices.get(&id).expect("admitted sequence outcome");
            outcomes[outcome_index].final_tokens = next;
            update_peaks(
                &mut peaks,
                used_blocks,
                config.block_tokens,
                &active,
                &prefixes,
            )?;
            trace.push(format!("{now}:grow:{id}:{next}:{target_blocks}"));
            if next < sequence.goal {
                ticks.insert(add(now, 1)?);
            }
        }

        if let Some(mut batch) = arrivals.remove(&now) {
            batch.sort_by(|a, b| a.id.cmp(&b.id));
            for seq in batch {
                let target_blocks = blocks(seq.prompt_tokens, config.block_tokens);
                let candidate_key = if config.sharing == SharingPolicy::ExactPrefix
                    && seq.shared_prefix_tokens > 0
                {
                    seq.shared_prefix.clone()
                } else {
                    None
                };
                let candidate_prefix_blocks = candidate_key
                    .as_ref()
                    .map_or(0, |_| seq.shared_prefix_tokens / config.block_tokens);
                let shared_key = (candidate_prefix_blocks > 0)
                    .then(|| candidate_key.clone())
                    .flatten();
                let shared_exists = shared_key
                    .as_ref()
                    .is_some_and(|key| prefixes.contains_key(key));
                let private_blocks = target_blocks
                    .checked_sub(candidate_prefix_blocks)
                    .ok_or(SimError::Invalid("shared prefix exceeds prompt blocks"))?;
                let new_prefix_blocks = if shared_key.is_some() && !shared_exists {
                    candidate_prefix_blocks
                } else {
                    0
                };
                let incremental_blocks = add(private_blocks, new_prefix_blocks)?;
                let required_blocks = add(used_blocks, incremental_blocks)?;

                if required_blocks > config.capacity_blocks {
                    failures = add(failures, 1)?;
                    let admission = if incremental_blocks > config.capacity_blocks {
                        Admission::RejectedTooLarge
                    } else {
                        Admission::RejectedCapacity
                    };
                    outcomes.push(SequenceOutcome {
                        id: seq.id.clone(),
                        admission,
                        prompt_tokens: seq.prompt_tokens,
                        final_tokens: 0,
                    });
                    trace.push(format!("{now}:reject:{}", seq.id));
                    continue;
                }

                if let Some(key) = &shared_key {
                    if shared_exists {
                        let allocation = prefixes
                            .get_mut(key)
                            .expect("checked shared prefix allocation");
                        allocation.references = add(allocation.references, 1)?;
                    } else {
                        prefixes.insert(
                            key.clone(),
                            PrefixAllocation {
                                blocks: candidate_prefix_blocks,
                                references: 1,
                            },
                        );
                    }
                }
                used_blocks = required_blocks;
                admitted = add(admitted, 1)?;
                let generation_ticks = ceil_div(seq.decode_tokens, seq.tokens_per_tick);
                let generation_duration = if seq.decode_tokens == 0 {
                    1
                } else {
                    add(generation_ticks, 1)?
                };
                let end = add(now, seq.lifetime.max(1).max(generation_duration))?;
                let goal = add(seq.prompt_tokens, seq.decode_tokens)?;
                active.insert(
                    seq.id.clone(),
                    Active {
                        seq: seq.clone(),
                        current: seq.prompt_tokens,
                        goal,
                        allocated_blocks: target_blocks,
                        end,
                        shared_key,
                        shared_prefix_blocks: candidate_prefix_blocks,
                    },
                );
                let outcome_index = outcomes.len();
                outcome_indices.insert(seq.id.clone(), outcome_index);
                outcomes.push(SequenceOutcome {
                    id: seq.id.clone(),
                    admission: Admission::Admitted,
                    prompt_tokens: seq.prompt_tokens,
                    final_tokens: seq.prompt_tokens,
                });
                update_peaks(
                    &mut peaks,
                    used_blocks,
                    config.block_tokens,
                    &active,
                    &prefixes,
                )?;
                trace.push(format!(
                    "{now}:admit:{}:{}:{target_blocks}",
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
        capacity_blocks: config.capacity_blocks,
        block_tokens: config.block_tokens,
        sharing: config.sharing,
        peak_blocks: peaks.blocks,
        final_blocks: used_blocks,
        peak_occupied_tokens: peaks.occupied_tokens,
        peak_live_tokens: peaks.live_tokens,
        peak_resident_tokens: peaks.resident_tokens,
        peak_internal_waste_tokens: peaks.internal_waste_tokens,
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
