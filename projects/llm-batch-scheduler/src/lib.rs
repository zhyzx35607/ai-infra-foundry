use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::DuplicateId(s) => write!(f, "duplicate request id: {s}"),
            Self::Overflow => write!(f, "service-time arithmetic overflow"),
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
    pub fn validate(&self, p: &ServiceProfile) -> Result<(), ScheduleError> {
        if self.id.is_empty() || self.model.is_empty() {
            return Err(ScheduleError::Invalid(
                "id and model must be nonempty".into(),
            ));
        }
        if self.input_tokens == 0
            || self.output_tokens == 0
            || self.tokens() > p.max_request_tokens as u64
            || self.tokens() > p.max_batch_tokens
        {
            return Err(ScheduleError::Invalid(format!(
                "request {} token bounds",
                self.id
            )));
        }
        if self.deadline_ms < self.arrival_ms {
            return Err(ScheduleError::Invalid(format!(
                "request {} deadline precedes arrival",
                self.id
            )));
        }
        if self.priority > 9 {
            return Err(ScheduleError::Invalid(format!(
                "request {} priority must be 0..=9",
                self.id
            )));
        }
        Ok(())
    }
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
}
impl ServiceProfile {
    pub fn validate(&self) -> Result<(), ScheduleError> {
        if self.max_batch_tokens == 0
            || self.max_sequences == 0
            || self.max_request_tokens < 2
            || self.prefill_tokens_per_ms == 0
            || self.decode_tokens_per_ms == 0
        {
            return Err(ScheduleError::Invalid("profile capacities and rates must be positive and request token limit at least two".into()));
        }
        Ok(())
    }
    fn service_ms(&self, rs: &[Request]) -> Result<u64, ScheduleError> {
        let prompt = rs.iter().map(|r| r.input_tokens as u64).max().unwrap_or(0);
        let decode = rs.iter().map(|r| r.output_tokens as u64).max().unwrap_or(0);
        self.launch_overhead_ms
            .checked_add(prompt.div_ceil(self.prefill_tokens_per_ms))
            .and_then(|v| v.checked_add(decode.div_ceil(self.decode_tokens_per_ms)))
            .ok_or(ScheduleError::Overflow)
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    EarliestDeadline,
    Priority,
    BestFit,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Scheduled,
    Rejected,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Decision {
    pub id: String,
    pub outcome: Outcome,
    pub reason: String,
    pub batch_id: Option<usize>,
    pub start_ms: Option<u64>,
    pub finish_ms: Option<u64>,
    pub queue_latency_ms: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Batch {
    pub id: usize,
    pub request_ids: Vec<String>,
    pub start_ms: u64,
    pub finish_ms: u64,
    pub tokens: u64,
    pub padded_tokens: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Schedule {
    pub policy: Policy,
    pub decisions: Vec<Decision>,
    pub batches: Vec<Batch>,
}

pub fn schedule(
    requests: &[Request],
    profile: &ServiceProfile,
    policy: Policy,
) -> Result<Schedule, ScheduleError> {
    profile.validate()?;
    let mut ids = BTreeSet::new();
    for r in requests {
        r.validate(profile)?;
        if !ids.insert(r.id.clone()) {
            return Err(ScheduleError::DuplicateId(r.id.clone()));
        }
    }
    let mut queue = requests.to_vec();
    queue.sort_by_key(|r| (r.arrival_ms, r.id.clone()));
    let mut decisions = Vec::new();
    let mut batches = Vec::new();
    let mut now = 0u64;
    let mut bid = 0usize;
    while !queue.is_empty() {
        now = now.max(queue.iter().map(|r| r.arrival_ms).min().unwrap());
        let ready: Vec<Request> = queue
            .iter()
            .filter(|r| r.arrival_ms <= now)
            .cloned()
            .collect();
        let mut order = ready;
        match policy {
            Policy::EarliestDeadline => order.sort_by_key(|r| {
                (
                    r.deadline_ms,
                    std::cmp::Reverse(r.priority),
                    r.arrival_ms,
                    r.id.clone(),
                )
            }),
            Policy::Priority => order.sort_by_key(|r| {
                (
                    std::cmp::Reverse(r.priority),
                    r.deadline_ms,
                    r.arrival_ms,
                    r.id.clone(),
                )
            }),
            Policy::BestFit => {
                order.sort_by_key(|r| (std::cmp::Reverse(r.tokens()), r.deadline_ms, r.id.clone()))
            }
        }
        let first = order.remove(0);
        let mut selected = vec![first.clone()];
        let mut token_sum = first.tokens();
        for candidate in order {
            if selected.len() >= profile.max_sequences {
                continue;
            }
            if !compatible(&selected[0], &candidate) {
                continue;
            }
            if token_sum + candidate.tokens() <= profile.max_batch_tokens {
                token_sum += candidate.tokens();
                selected.push(candidate);
            }
        }
        // Reject a request that cannot finish by its own deadline even when run alone; this is an explicit admission decision.
        let singles = selected
            .iter()
            .filter(|r| {
                let finish = now.saturating_add(
                    profile
                        .service_ms(std::slice::from_ref(*r))
                        .unwrap_or(u64::MAX),
                );
                finish > r.deadline_ms
            })
            .cloned()
            .collect::<Vec<_>>();
        if !singles.is_empty() {
            for r in &singles {
                decisions.push(Decision {
                    id: r.id.clone(),
                    outcome: Outcome::Rejected,
                    reason: "infeasible_deadline_even_as_singleton".into(),
                    batch_id: None,
                    start_ms: None,
                    finish_ms: None,
                    queue_latency_ms: None,
                });
                queue.retain(|x| x.id != r.id);
            }
            selected.retain(|r| !singles.iter().any(|x| x.id == r.id));
            if selected.is_empty() {
                continue;
            }
            token_sum = selected.iter().map(Request::tokens).sum();
        }
        // If batching caused a miss, deterministically keep the most urgent feasible singleton and return the rest to the queue.
        let mut feasible = selected.clone();
        feasible.sort_by_key(|r| (r.deadline_ms, std::cmp::Reverse(r.priority), r.id.clone()));
        while feasible.len() > 1
            && profile
                .service_ms(&feasible)?
                .checked_add(now)
                .ok_or(ScheduleError::Overflow)?
                > feasible.iter().map(|r| r.deadline_ms).min().unwrap()
        {
            let r = feasible.pop().unwrap();
            selected.retain(|x| x.id != r.id);
            token_sum -= r.tokens();
        }
        let finish = now
            .checked_add(profile.service_ms(&selected)?)
            .ok_or(ScheduleError::Overflow)?;
        let padded = selected
            .iter()
            .map(|r| r.output_tokens as u64)
            .max()
            .unwrap_or(0)
            * selected.len() as u64;
        let batch = Batch {
            id: bid,
            request_ids: selected.iter().map(|r| r.id.clone()).collect(),
            start_ms: now,
            finish_ms: finish,
            tokens: token_sum,
            padded_tokens: padded,
        };
        for r in &selected {
            decisions.push(Decision {
                id: r.id.clone(),
                outcome: Outcome::Scheduled,
                reason: if now > r.arrival_ms {
                    "waited_for_previous_batch_completion".into()
                } else {
                    "admitted_to_compatible_batch".into()
                },
                batch_id: Some(bid),
                start_ms: Some(now),
                finish_ms: Some(finish),
                queue_latency_ms: Some(now.saturating_sub(r.arrival_ms)),
            });
        }
        batches.push(batch);
        queue.retain(|r| !selected.iter().any(|x| x.id == r.id));
        now = finish;
        bid += 1;
    }
    decisions.sort_by_key(|d| d.id.clone());
    Ok(Schedule {
        policy,
        decisions,
        batches,
    })
}
fn compatible(a: &Request, b: &Request) -> bool {
    a.model == b.model && a.adapter == b.adapter
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Metrics {
    pub seed: u64,
    pub policy: Policy,
    pub requests: u64,
    pub admitted: u64,
    pub rejected: u64,
    pub throughput_per_second: u64,
    pub deadline_misses: u64,
    pub padding_waste_tokens: u64,
    pub queue_latency_p50_ms: u64,
    pub queue_latency_p95_ms: u64,
    pub batches: u64,
}
pub fn simulate(
    seed: u64,
    count: usize,
    profile: &ServiceProfile,
    policy: Policy,
) -> Result<Metrics, ScheduleError> {
    let mut rng = seed;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        rng
    };
    let mut rs = Vec::with_capacity(count);
    for i in 0..count {
        let a = next();
        let arrival = (i as u64 / 3) * 2 + (a % 3);
        let input = (1 + (a % 240) as u32).min(profile.max_request_tokens - 1);
        let output = (1 + ((a >> 9) % 120) as u32).min(profile.max_request_tokens - input);
        let p = ((a >> 20) % 10) as u8;
        let slack = 20 + ((a >> 32) % 500);
        rs.push(Request {
            id: format!("r{i:06}"),
            arrival_ms: arrival,
            deadline_ms: arrival + slack,
            input_tokens: input,
            output_tokens: output,
            priority: p,
            model: format!("model-{}", (a >> 40) % 2),
            adapter: if a & 8 == 0 {
                None
            } else {
                Some(format!("adapter-{}", (a >> 44) % 2))
            },
        })
    }
    let result = schedule(&rs, profile, policy)?;
    let admitted = result
        .decisions
        .iter()
        .filter(|d| d.outcome == Outcome::Scheduled)
        .count() as u64;
    let rejected = result.decisions.len() as u64 - admitted;
    let mut lat: Vec<u64> = result
        .decisions
        .iter()
        .filter_map(|d| d.queue_latency_ms)
        .collect();
    lat.sort_unstable();
    let percentile = |p: usize| {
        if lat.is_empty() {
            0
        } else {
            lat[((lat.len() - 1) * p).div_ceil(100)]
        }
    };
    let span = result
        .batches
        .iter()
        .map(|b| b.finish_ms)
        .max()
        .unwrap_or(0)
        .max(1);
    let misses = result
        .batches
        .iter()
        .flat_map(|b| b.request_ids.iter().map(move |id| (id, b.finish_ms)))
        .filter(|(id, f)| {
            rs.iter()
                .find(|r| &r.id == *id)
                .is_some_and(|r| *f > r.deadline_ms)
        })
        .count() as u64;
    Ok(Metrics {
        seed,
        policy,
        requests: count as u64,
        admitted,
        rejected,
        throughput_per_second: admitted.saturating_mul(1000) / span,
        deadline_misses: misses,
        padding_waste_tokens: result
            .batches
            .iter()
            .map(|b| {
                b.padded_tokens.saturating_sub(
                    b.request_ids
                        .iter()
                        .map(|id| rs.iter().find(|r| r.id == *id).unwrap().output_tokens as u64)
                        .sum::<u64>(),
                )
            })
            .sum(),
        queue_latency_p50_ms: percentile(50),
        queue_latency_p95_ms: percentile(95),
        batches: result.batches.len() as u64,
    })
}
