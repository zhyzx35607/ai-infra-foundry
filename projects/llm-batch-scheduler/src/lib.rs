use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    Invalid(String),
    DuplicateId(String),
    Overflow,
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => write!(f, "invalid input: {reason}"),
            Self::DuplicateId(id) => write!(f, "duplicate request id: {id}"),
            Self::Overflow => write!(f, "simulation time overflow"),
        }
    }
}

impl std::error::Error for ScheduleError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub arrival_ms: u64,
    pub deadline_ms: u64,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub priority: u8,
    pub model: String,
    pub adapter: Option<String>,
}

impl Request {
    pub fn tokens(&self) -> u64 {
        self.input_tokens as u64 + self.output_tokens as u64
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceProfile {
    pub max_batch_tokens: u64,
    pub max_sequences: usize,
    pub max_request_tokens: u32,
    pub prefill_tokens_per_ms: u64,
    pub decode_tokens_per_ms: u64,
    pub launch_overhead_ms: u64,
    pub kv_tokens: u64,
}

impl ServiceProfile {
    pub fn validate(&self) -> Result<(), ScheduleError> {
        if self.max_batch_tokens == 0
            || self.max_sequences == 0
            || self.max_request_tokens < 2
            || self.prefill_tokens_per_ms == 0
            || self.decode_tokens_per_ms == 0
            || self.kv_tokens == 0
        {
            return Err(ScheduleError::Invalid(
                "capacities and token rates must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    ShortestRemainingWork,
    DeadlineAware,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestResult {
    pub id: String,
    pub admitted: bool,
    pub completion_ms: Option<u64>,
    pub queue_delay_ms: u64,
    pub deadline_missed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Metrics {
    pub seed: u64,
    pub policy: Policy,
    pub requests: u64,
    pub completed: u64,
    pub rejected: u64,
    pub throughput_per_second: u64,
    pub queue_delay_p50_ms: u64,
    pub queue_delay_p95_ms: u64,
    pub deadline_misses: u64,
    pub preemptions: u64,
    pub token_utilization_per_mille: u64,
    pub kv_utilization_per_mille: u64,
    pub results: Vec<RequestResult>,
}

#[derive(Clone)]
struct State {
    request: Request,
    remaining: u32,
    first_admitted: Option<u64>,
}

fn priority_key(policy: Policy, state: &State) -> (u64, u64, String) {
    match policy {
        Policy::Fifo => (state.request.arrival_ms, 0, state.request.id.clone()),
        Policy::ShortestRemainingWork => (state.remaining as u64, 0, state.request.id.clone()),
        Policy::DeadlineAware => (
            state.request.deadline_ms,
            9 - state.request.priority as u64,
            state.request.id.clone(),
        ),
    }
}

fn resident_tokens(state: &State) -> u64 {
    state.request.input_tokens as u64 + (state.request.output_tokens - state.remaining) as u64
}

pub fn simulate_requests(
    seed: u64,
    requests: &[Request],
    profile: &ServiceProfile,
    policy: Policy,
) -> Result<Metrics, ScheduleError> {
    profile.validate()?;
    let mut ids = BTreeSet::new();
    for request in requests {
        if request.id.is_empty()
            || request.model.is_empty()
            || request.input_tokens == 0
            || request.output_tokens == 0
            || request.priority > 9
            || request.deadline_ms < request.arrival_ms
            || request.tokens() > profile.max_request_tokens as u64
            || request.tokens() > profile.kv_tokens
            || request.tokens() > profile.max_batch_tokens
        {
            return Err(ScheduleError::Invalid(format!(
                "request {} violates bounds",
                request.id
            )));
        }
        if !ids.insert(request.id.clone()) {
            return Err(ScheduleError::DuplicateId(request.id.clone()));
        }
    }

    let mut order: Vec<usize> = (0..requests.len()).collect();
    order.sort_by_key(|&index| (requests[index].arrival_ms, requests[index].id.clone()));
    let mut states: Vec<State> = requests
        .iter()
        .cloned()
        .map(|request| State {
            remaining: request.output_tokens,
            request,
            first_admitted: None,
        })
        .collect();
    let mut pending = Vec::new();
    let mut running = Vec::new();
    let mut next = 0;
    let mut now = 0u64;
    let mut completed = BTreeMap::<usize, u64>::new();
    let mut preemptions = 0u64;
    let mut generated_tokens = 0u64;
    let mut kv_token_ms = 0u64;
    let mut busy_ms = 0u64;

    while completed.len() < requests.len() {
        while next < order.len() && states[order[next]].request.arrival_ms <= now {
            pending.push(order[next]);
            next += 1;
        }
        pending.sort_by_key(|&index| priority_key(policy, &states[index]));

        while let Some(&candidate) = pending.first() {
            let used_kv: u64 = running
                .iter()
                .map(|&index| resident_tokens(&states[index]))
                .sum();
            let needed = states[candidate].request.input_tokens as u64;
            let capacity_available = running.len() < profile.max_sequences
                && used_kv.saturating_add(needed) <= profile.kv_tokens;
            let more_urgent_running = running.iter().any(|&index| {
                policy != Policy::Fifo
                    && priority_key(policy, &states[candidate])
                        < priority_key(policy, &states[index])
            });
            if capacity_available && !more_urgent_running {
                pending.remove(0);
                states[candidate].first_admitted.get_or_insert(now);
                running.push(candidate);
                continue;
            }

            if policy != Policy::Fifo && !running.is_empty() {
                let least_urgent = *running
                    .iter()
                    .max_by_key(|&&index| priority_key(policy, &states[index]))
                    .expect("running is nonempty");
                if priority_key(policy, &states[candidate])
                    < priority_key(policy, &states[least_urgent])
                {
                    running.retain(|&index| index != least_urgent);
                    pending.push(least_urgent);
                    preemptions += 1;
                    pending.sort_by_key(|&index| priority_key(policy, &states[index]));
                    continue;
                }
            }
            break;
        }

        if running.is_empty() {
            if next < order.len() {
                now = now.max(states[order[next]].request.arrival_ms);
                continue;
            }
            break;
        }

        let next_arrival = if next < order.len() {
            states[order[next]].request.arrival_ms
        } else {
            u64::MAX
        };
        let until_arrival = next_arrival.saturating_sub(now).max(1);
        let until_completion = running
            .iter()
            .map(|&index| (states[index].remaining as u64).div_ceil(profile.decode_tokens_per_ms))
            .min()
            .unwrap_or(1);
        let duration = until_arrival.min(until_completion).max(1);
        let step_tokens = profile.decode_tokens_per_ms.saturating_mul(duration);
        let batch_kv: u64 = running
            .iter()
            .map(|&index| resident_tokens(&states[index]))
            .sum();
        now = now.checked_add(duration).ok_or(ScheduleError::Overflow)?;
        busy_ms = busy_ms.saturating_add(duration);
        generated_tokens = generated_tokens.saturating_add(
            (running.len() as u64).saturating_mul(step_tokens).min(
                running
                    .iter()
                    .map(|&index| states[index].remaining as u64)
                    .sum(),
            ),
        );
        kv_token_ms = kv_token_ms.saturating_add(batch_kv.saturating_mul(duration));

        for &index in &running {
            states[index].remaining = states[index]
                .remaining
                .saturating_sub(step_tokens.min(u32::MAX as u64) as u32);
        }
        let finished: Vec<usize> = running
            .iter()
            .copied()
            .filter(|&index| states[index].remaining == 0)
            .collect();
        for index in finished {
            completed.insert(index, now);
            running.retain(|&active| active != index);
        }
    }

    let mut results = Vec::with_capacity(requests.len());
    let mut delays = Vec::new();
    let mut deadline_misses = 0u64;
    for (index, state) in states.iter().enumerate() {
        let completion = completed.get(&index).copied();
        let admitted = completion.is_some();
        let delay = state
            .first_admitted
            .map(|time| time.saturating_sub(state.request.arrival_ms))
            .unwrap_or(0);
        if admitted {
            delays.push(delay);
        }
        let missed = completion.is_some_and(|time| time > state.request.deadline_ms);
        deadline_misses += u64::from(missed);
        results.push(RequestResult {
            id: state.request.id.clone(),
            admitted,
            completion_ms: completion,
            queue_delay_ms: delay,
            deadline_missed: missed,
        });
    }
    results.sort_by_key(|result| result.id.clone());
    delays.sort_unstable();
    let percentile = |percent: usize| {
        if delays.is_empty() {
            0
        } else {
            delays[((delays.len() - 1) * percent).div_ceil(100)]
        }
    };
    let completed_count = completed.len() as u64;
    let span = completed.values().copied().max().unwrap_or(1).max(1);
    Ok(Metrics {
        seed,
        policy,
        requests: requests.len() as u64,
        completed: completed_count,
        rejected: requests.len() as u64 - completed_count,
        throughput_per_second: completed_count.saturating_mul(1000) / span,
        queue_delay_p50_ms: percentile(50),
        queue_delay_p95_ms: percentile(95),
        deadline_misses,
        preemptions,
        token_utilization_per_mille: generated_tokens
            .saturating_mul(1000)
            .checked_div(profile.max_batch_tokens.saturating_mul(busy_ms).max(1))
            .unwrap_or(0)
            .min(1000),
        kv_utilization_per_mille: kv_token_ms
            .saturating_mul(1000)
            .checked_div(profile.kv_tokens.saturating_mul(busy_ms).max(1))
            .unwrap_or(0)
            .min(1000),
        results,
    })
}

pub fn generate(seed: u64, count: usize, profile: &ServiceProfile) -> Vec<Request> {
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    (0..count)
        .map(|index| {
            let value = next();
            let input = (1 + value % 64) as u32;
            let input = input.min(profile.max_request_tokens - 1);
            let output = (1 + (value >> 8) % 48) as u32;
            let output = output.min(profile.max_request_tokens - input);
            let arrival = (index as u64 / 4) * 2 + (value >> 16) % 3;
            Request {
                id: format!("r{index:06}"),
                arrival_ms: arrival,
                deadline_ms: arrival + 20 + (value >> 32) % 250,
                input_tokens: input,
                output_tokens: output,
                priority: ((value >> 24) % 10) as u8,
                model: "default".into(),
                adapter: None,
            }
        })
        .collect()
}

pub fn simulate(
    seed: u64,
    count: usize,
    profile: &ServiceProfile,
    policy: Policy,
) -> Result<Metrics, ScheduleError> {
    simulate_requests(seed, &generate(seed, count, profile), profile, policy)
}
