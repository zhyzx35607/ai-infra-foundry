use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Shape {
    pub dimensions: Vec<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ExecutionConstraints {
    #[serde(default)]
    pub precision: String,
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub device: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct CompatibilityKey {
    pub model: String,
    pub shape: Shape,
    pub constraints: ExecutionConstraints,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub deadline: u64,
    pub key: CompatibilityKey,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Input {
    Request { request: Request },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub max_wait: u64,
    pub max_batch_size: usize,
    pub starvation_bound: u64,
    /// Fixed service time for one batch; batch size affects throughput/utilization, not duration.
    pub service_time: u64,
}

impl Policy {
    pub fn immediate(max_batch_size: usize) -> Self {
        Self {
            name: "immediate".into(),
            max_wait: 0,
            max_batch_size,
            starvation_bound: 0,
            service_time: 1,
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.max_batch_size > 0, "max_batch_size must be positive");
        anyhow::ensure!(self.service_time > 0, "service_time must be positive");
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub requests: usize,
    pub batches: usize,
    pub mean_queue_delay: f64,
    pub max_queue_delay: u64,
    pub batch_utilization: f64,
    pub deadline_misses: usize,
    pub throughput_requests_per_time: f64,
    pub elapsed_time: u64,
}

#[derive(Clone)]
struct Queued {
    request: Request,
    sequence: usize,
}

pub fn simulate(requests: &[Request], policy: &Policy) -> anyhow::Result<Metrics> {
    policy.validate()?;
    let mut arrivals: Vec<_> = requests
        .iter()
        .cloned()
        .enumerate()
        .map(|(sequence, request)| Queued { request, sequence })
        .collect();
    arrivals.sort_by_key(|q| (q.request.arrival, q.sequence));
    let mut queue: BTreeMap<CompatibilityKey, Vec<Queued>> = BTreeMap::new();
    let mut next = 0;
    let mut now = arrivals.first().map_or(0, |q| q.request.arrival);
    let mut busy_until = now;
    let mut delay_total = 0u128;
    let mut max_delay = 0;
    let mut misses = 0;
    let mut batches = 0;
    let mut batch_items = 0usize;
    let mut last_completion = now;

    while next < arrivals.len() || !queue.is_empty() {
        if next < arrivals.len() && arrivals[next].request.arrival > now && queue.is_empty() {
            now = arrivals[next].request.arrival;
            if busy_until < now {
                busy_until = now;
            }
        }
        while next < arrivals.len() && arrivals[next].request.arrival <= now {
            let q = arrivals[next].clone();
            queue.entry(q.request.key.clone()).or_default().push(q);
            next += 1;
        }
        if now < busy_until {
            let arrival = arrivals.get(next).map(|q| q.request.arrival);
            let due = earliest_due(&queue, policy);
            now = [arrival, due]
                .into_iter()
                .flatten()
                .filter(|t| *t > now)
                .min()
                .unwrap_or(busy_until)
                .min(busy_until);
            if now < busy_until && next < arrivals.len() && arrivals[next].request.arrival <= now {
                continue;
            }
            if now < busy_until {
                continue;
            }
        }
        if queue.is_empty() {
            continue;
        }
        if now < busy_until {
            continue;
        }
        if let Some(due) = earliest_due(&queue, policy) {
            if now < due {
                let next_arrival = arrivals.get(next).map(|q| q.request.arrival);
                let wake = next_arrival.filter(|arrival| *arrival < due).unwrap_or(due);
                now = wake.max(now);
                continue;
            }
        }
        let selected = select_key(&queue, now, policy).expect("nonempty queue has a key");
        let members = queue.get_mut(&selected).expect("selected key exists");
        members.sort_by_key(|q| (q.request.deadline, q.sequence));
        let take = members.len().min(policy.max_batch_size);
        let batch: Vec<_> = members.drain(..take).collect();
        if members.is_empty() {
            queue.remove(&selected);
        }
        for item in &batch {
            let delay = now.saturating_sub(item.request.arrival);
            delay_total += u128::from(delay);
            max_delay = max_delay.max(delay);
            if now > item.request.deadline {
                misses += 1;
            }
        }
        batches += 1;
        batch_items += batch.len();
        busy_until = now.saturating_add(policy.service_time);
        last_completion = busy_until;
        now = busy_until;
    }
    let elapsed = if requests.is_empty() {
        0
    } else {
        last_completion
            .saturating_sub(arrivals[0].request.arrival)
            .max(1)
    };
    Ok(Metrics {
        requests: requests.len(),
        batches,
        mean_queue_delay: if requests.is_empty() {
            0.0
        } else {
            delay_total as f64 / requests.len() as f64
        },
        max_queue_delay: max_delay,
        batch_utilization: if batches == 0 {
            0.0
        } else {
            batch_items as f64 / (batches * policy.max_batch_size) as f64
        },
        deadline_misses: misses,
        throughput_requests_per_time: if elapsed == 0 {
            0.0
        } else {
            requests.len() as f64 / elapsed as f64
        },
        elapsed_time: elapsed,
    })
}

fn earliest_due(queue: &BTreeMap<CompatibilityKey, Vec<Queued>>, policy: &Policy) -> Option<u64> {
    queue
        .values()
        .filter_map(|items| {
            let first = items
                .iter()
                .min_by_key(|q| (q.request.arrival, q.sequence))?;
            Some(
                first
                    .request
                    .arrival
                    .saturating_add(policy.max_wait)
                    .min(first.request.deadline),
            )
        })
        .min()
}

fn select_key(
    queue: &BTreeMap<CompatibilityKey, Vec<Queued>>,
    now: u64,
    policy: &Policy,
) -> Option<CompatibilityKey> {
    queue
        .iter()
        .min_by_key(|(_, items)| {
            let oldest = items
                .iter()
                .min_by_key(|q| (q.request.arrival, q.sequence))
                .expect("groups are nonempty");
            let oldest_age = now.saturating_sub(oldest.request.arrival);
            let ready = now
                >= oldest
                    .request
                    .arrival
                    .saturating_add(policy.max_wait)
                    .min(oldest.request.deadline);
            let aged = policy.starvation_bound > 0 && oldest_age >= policy.starvation_bound;
            (
                !(ready || aged),
                oldest.request.deadline,
                oldest.request.arrival,
                oldest.sequence,
            )
        })
        .map(|(key, _)| key.clone())
}

pub fn seeded_workload(seed: u64, count: usize, arrival_span: u64) -> Vec<Request> {
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for index in 0..count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let arrival = if arrival_span == 0 {
            0
        } else {
            state % arrival_span
        };
        let shape_id = (state >> 17) % 3;
        requests.push(Request {
            id: format!("req-{index:05}"),
            arrival,
            deadline: arrival.saturating_add(2 + ((state >> 29) % 12)),
            key: CompatibilityKey {
                model: if state & 1 == 0 { "model-a" } else { "model-b" }.into(),
                shape: Shape {
                    dimensions: vec![1 + shape_id as u32, 128, 128],
                },
                constraints: ExecutionConstraints {
                    precision: if state & 2 == 0 { "fp16" } else { "bf16" }.into(),
                    adapter: None,
                    device: "gpu0".into(),
                },
            },
        });
    }
    requests.sort_by_key(|r| (r.arrival, r.id.clone()));
    requests
}

pub fn parse_jsonl(input: &str) -> anyhow::Result<Vec<Request>> {
    input
        .lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .map(|(line, text)| {
            let parsed: Input = serde_json::from_str(text)
                .map_err(|e| anyhow::anyhow!("line {}: {e}", line + 1))?;
            match parsed {
                Input::Request { request } => Ok(request),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(id: &str, arrival: u64, deadline: u64, shape: u32) -> Request {
        Request {
            id: id.into(),
            arrival,
            deadline,
            key: CompatibilityKey {
                model: "m".into(),
                shape: Shape {
                    dimensions: vec![shape],
                },
                constraints: ExecutionConstraints {
                    precision: "fp16".into(),
                    adapter: None,
                    device: "gpu".into(),
                },
            },
        }
    }
    #[test]
    fn batches_compatible_requests_but_never_crosses_shape_or_size() {
        let policy = Policy {
            name: "batch".into(),
            max_wait: 3,
            max_batch_size: 2,
            starvation_bound: 5,
            service_time: 1,
        };
        let stats = simulate(
            &[req("a", 0, 10, 1), req("b", 1, 10, 1), req("c", 1, 10, 2)],
            &policy,
        )
        .unwrap();
        assert_eq!(stats.batches, 2);
        assert_eq!(stats.batch_utilization, 0.75);
    }
    #[test]
    fn empty_queue_and_deadline_tie_are_deterministic() {
        let policy = Policy {
            name: "batch".into(),
            max_wait: 5,
            max_batch_size: 4,
            starvation_bound: 8,
            service_time: 1,
        };
        assert_eq!(simulate(&[], &policy).unwrap(), Metrics::default());
        let stats = simulate(&[req("tie", 0, 5, 1)], &policy).unwrap();
        assert_eq!(stats.max_queue_delay, 5);
        assert_eq!(stats.deadline_misses, 0);
    }
    #[test]
    fn starvation_bound_flushes_old_compatible_group() {
        let policy = Policy {
            name: "batch".into(),
            max_wait: 20,
            max_batch_size: 8,
            starvation_bound: 2,
            service_time: 1,
        };
        let stats = simulate(&[req("a", 0, 50, 1), req("b", 2, 50, 2)], &policy).unwrap();
        assert_eq!(stats.max_queue_delay, 20);
    }
    #[test]
    fn generated_workload_is_repeatable() {
        assert_eq!(
            serde_json::to_string(&seeded_workload(7, 50, 12)).unwrap(),
            serde_json::to_string(&seeded_workload(7, 50, 12)).unwrap()
        );
    }
}
