use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    Invalid(String),
    DuplicateId(String),
}
impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::DuplicateId(s) => write!(f, "duplicate request id: {s}"),
        }
    }
}
impl std::error::Error for PackError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    pub arrival_ms: u64,
    pub deadline_ms: u64,
}
impl Request {
    #[must_use]
    pub fn length(&self) -> u64 {
        u64::from(self.prompt_tokens) + u64::from(self.output_tokens)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCapacity {
    pub max_batch_tokens: u64,
    pub max_sequences: usize,
    pub max_queue_delay_ms: u64,
    pub service_ms_per_token: u64,
    pub launch_overhead_ms: u64,
}
impl ModelCapacity {
    pub fn validate(&self) -> Result<(), PackError> {
        if self.max_batch_tokens == 0 || self.max_sequences == 0 || self.service_ms_per_token == 0 {
            return Err(PackError::Invalid(
                "token, sequence, and service capacities must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    LengthBucket,
    DeadlineAware,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Batch {
    pub index: usize,
    pub request_ids: Vec<String>,
    pub start_ms: u64,
    pub completion_ms: u64,
    pub padded_tokens: u64,
    pub useful_tokens: u64,
    pub utilization: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RequestMetric {
    pub request_id: String,
    pub batch_index: usize,
    pub queue_latency_ms: u64,
    pub completion_ms: u64,
    pub deadline_missed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub policy: Policy,
    pub batches: Vec<Batch>,
    pub requests: Vec<RequestMetric>,
    pub padding_efficiency: f64,
    pub batch_utilization: f64,
    pub deadline_misses: usize,
    pub mean_queue_latency_ms: f64,
}

fn validate(reqs: &[Request], cap: &ModelCapacity) -> Result<(), PackError> {
    cap.validate()?;
    let mut ids = BTreeSet::new();
    for r in reqs {
        if r.id.is_empty() {
            return Err(PackError::Invalid("request id must not be empty".into()));
        }
        if !ids.insert(&r.id) {
            return Err(PackError::DuplicateId(r.id.clone()));
        }
        if r.prompt_tokens == 0 || r.output_tokens == 0 {
            return Err(PackError::Invalid(format!(
                "request {} must have positive prompt and output tokens",
                r.id
            )));
        }
        if r.deadline_ms < r.arrival_ms {
            return Err(PackError::Invalid(format!(
                "request {} deadline precedes arrival",
                r.id
            )));
        }
        if r.length() > cap.max_batch_tokens {
            return Err(PackError::Invalid(format!(
                "request {} exceeds batch token capacity",
                r.id
            )));
        }
    }
    Ok(())
}
fn order_queue(queue: &mut [usize], reqs: &[Request], policy: Policy) {
    queue.sort_by(|&a, &b| match policy {
        Policy::Fifo => (reqs[a].arrival_ms, &reqs[a].id).cmp(&(reqs[b].arrival_ms, &reqs[b].id)),
        Policy::LengthBucket => (
            (reqs[a].length().next_power_of_two()),
            reqs[a].arrival_ms,
            &reqs[a].id,
        )
            .cmp(&(
                reqs[b].length().next_power_of_two(),
                reqs[b].arrival_ms,
                &reqs[b].id,
            )),
        Policy::DeadlineAware => (reqs[a].deadline_ms, reqs[a].arrival_ms, &reqs[a].id).cmp(&(
            reqs[b].deadline_ms,
            reqs[b].arrival_ms,
            &reqs[b].id,
        )),
    });
}

/// Simulates a single-server online batcher. A partial batch waits at most max_queue_delay_ms.
pub fn simulate(
    reqs: &[Request],
    cap: &ModelCapacity,
    policy: Policy,
) -> Result<Metrics, PackError> {
    validate(reqs, cap)?;
    let mut arrivals: Vec<usize> = (0..reqs.len()).collect();
    arrivals.sort_by_key(|&i| (reqs[i].arrival_ms, reqs[i].deadline_ms, reqs[i].id.clone()));
    let mut queue: Vec<usize> = Vec::new();
    let mut batches = Vec::new();
    let mut metrics = Vec::new();
    let mut next = 0;
    let mut server_free = 0u64;
    while next < arrivals.len() || !queue.is_empty() {
        if queue.is_empty() {
            queue.push(arrivals[next]);
            next += 1;
        }
        let oldest = queue.iter().map(|&i| reqs[i].arrival_ms).min().unwrap_or(0);
        let timeout = oldest.saturating_add(cap.max_queue_delay_ms);
        let next_arrival = arrivals
            .get(next)
            .map(|&i| reqs[i].arrival_ms)
            .unwrap_or(u64::MAX);
        let now = next_arrival.min(timeout);
        while next < arrivals.len()
            && reqs[arrivals[next]].arrival_ms <= now
            && now < timeout
            && queue.len() < cap.max_sequences
        {
            queue.push(arrivals[next]);
            next += 1;
        }
        let dispatch_at = now.max(server_free);
        order_queue(&mut queue, reqs, policy);
        let mut chosen = Vec::new();
        let mut max_len = 0u64;
        for &candidate in &queue {
            if chosen.len() == cap.max_sequences {
                break;
            }
            let projected = max_len.max(reqs[candidate].length()) * (chosen.len() as u64 + 1);
            if projected <= cap.max_batch_tokens {
                chosen.push(candidate);
                max_len = max_len.max(reqs[candidate].length());
            }
        }
        if chosen.is_empty() {
            return Err(PackError::Invalid("no request fits model capacity".into()));
        }
        for i in &chosen {
            if let Some(pos) = queue.iter().position(|q| q == i) {
                queue.remove(pos);
            }
        }
        let useful: u64 = chosen.iter().map(|&i| reqs[i].length()).sum();
        let padded = max_len * chosen.len() as u64;
        let completion = dispatch_at
            .saturating_add(cap.launch_overhead_ms)
            .saturating_add(padded.saturating_mul(cap.service_ms_per_token));
        let bi = batches.len();
        for &i in &chosen {
            metrics.push(RequestMetric {
                request_id: reqs[i].id.clone(),
                batch_index: bi,
                queue_latency_ms: dispatch_at.saturating_sub(reqs[i].arrival_ms),
                completion_ms: completion,
                deadline_missed: completion > reqs[i].deadline_ms,
            });
        }
        batches.push(Batch {
            index: bi,
            request_ids: chosen.iter().map(|&i| reqs[i].id.clone()).collect(),
            start_ms: dispatch_at,
            completion_ms: completion,
            padded_tokens: padded,
            useful_tokens: useful,
            utilization: useful as f64 / padded as f64,
        });
        server_free = completion;
        if queue.is_empty()
            && next < arrivals.len()
            && reqs[arrivals[next]].arrival_ms < server_free
        {
            while next < arrivals.len() && reqs[arrivals[next]].arrival_ms < server_free {
                queue.push(arrivals[next]);
                next += 1;
            }
        }
    }
    metrics.sort_by(|a, b| a.request_id.cmp(&b.request_id));
    let useful: u64 = batches.iter().map(|b| b.useful_tokens).sum();
    let padded: u64 = batches.iter().map(|b| b.padded_tokens).sum();
    let count = metrics.len();
    let batch_count = batches.len();
    let misses = metrics.iter().filter(|m| m.deadline_missed).count();
    let latency = metrics.iter().map(|m| m.queue_latency_ms).sum::<u64>();
    Ok(Metrics {
        policy,
        batches,
        requests: metrics,
        padding_efficiency: if padded == 0 {
            1.0
        } else {
            useful as f64 / padded as f64
        },
        batch_utilization: if batch_count == 0 {
            0.0
        } else {
            count as f64 / (batch_count * cap.max_sequences) as f64
        },
        deadline_misses: misses,
        mean_queue_latency_ms: if count == 0 {
            0.0
        } else {
            latency as f64 / count as f64
        },
    })
}

#[must_use]
pub fn seeded_workload(seed: u64, count: usize, max_arrival_ms: u64) -> Vec<Request> {
    let mut state = seed;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let p = 4 + (state % 240) as u32;
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let o = 4 + (state % 128) as u32;
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let a = if max_arrival_ms == 0 {
            0
        } else {
            state % max_arrival_ms
        };
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let slack = 1_500 + state % 15_000;
        out.push(Request {
            id: format!("req-{i:06}"),
            prompt_tokens: p,
            output_tokens: o,
            arrival_ms: a,
            deadline_ms: a.saturating_add(slack),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cap() -> ModelCapacity {
        ModelCapacity {
            max_batch_tokens: 4096,
            max_sequences: 4,
            max_queue_delay_ms: 10,
            service_ms_per_token: 1,
            launch_overhead_ms: 1,
        }
    }
    #[test]
    fn deterministic_replay_and_capacity_invariants() {
        let workload = seeded_workload(41, 80, 25);
        for policy in [Policy::Fifo, Policy::LengthBucket, Policy::DeadlineAware] {
            let a = simulate(&workload, &cap(), policy).unwrap();
            let b = simulate(&workload, &cap(), policy).unwrap();
            assert_eq!(a, b);
            for batch in a.batches {
                assert!(batch.request_ids.len() <= cap().max_sequences);
                assert!(batch.padded_tokens <= cap().max_batch_tokens);
                assert!(batch.padded_tokens >= batch.useful_tokens);
            }
        }
    }
    #[test]
    fn policies_have_measurably_different_tradeoffs() {
        let w = seeded_workload(17, 120, 30);
        let c = cap();
        let reports: Vec<_> = [Policy::Fifo, Policy::LengthBucket, Policy::DeadlineAware]
            .into_iter()
            .map(|p| simulate(&w, &c, p).unwrap())
            .collect();
        assert!(reports.windows(2).any(|pair| pair[0].padding_efficiency
            != pair[1].padding_efficiency
            || pair[0].deadline_misses != pair[1].deadline_misses
            || pair[0].mean_queue_latency_ms != pair[1].mean_queue_latency_ms));
    }
    #[test]
    fn rejects_duplicate_and_invalid_requests() {
        let r = Request {
            id: "x".into(),
            prompt_tokens: 3,
            output_tokens: 4,
            arrival_ms: 2,
            deadline_ms: 1,
        };
        assert!(simulate(std::slice::from_ref(&r), &cap(), Policy::Fifo).is_err());
        let mut r2 = r;
        r2.deadline_ms = 3;
        assert!(matches!(
            simulate(&[r2.clone(), r2], &cap(), Policy::Fifo),
            Err(PackError::DuplicateId(_))
        ));
    }
}
