use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub version: u32,
    pub requests: Vec<RequestSpec>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestSpec {
    pub id: u64,
    pub arrival: u64,
    pub prompt_tokens: u32,
    pub decode_tokens: u32,
    #[serde(default)]
    pub cancel_at: Option<u64>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionPolicy {
    Reject,
    EvictOldest,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Metrics {
    pub page_size: u32,
    pub capacity_blocks: usize,
    pub allocated_tokens: u64,
    pub live_tokens: u64,
    pub internal_fragmentation_tokens: u64,
    pub peak_blocks: usize,
    pub rejected_requests: u64,
    pub completed_requests: u64,
    pub cancelled_requests: u64,
    pub completion_latency_total: u64,
}
#[derive(Clone, Debug)]
struct Active {
    blocks: Vec<usize>,
    live: u32,
    started: u64,
}
pub struct Simulator {
    page_size: u32,
    capacity: usize,
    policy: AdmissionPolicy,
}
impl Simulator {
    pub fn new(
        page_size: u32,
        capacity_blocks: usize,
        policy: AdmissionPolicy,
    ) -> Result<Self, String> {
        if page_size == 0 || capacity_blocks == 0 {
            return Err("page size and capacity must be positive".into());
        }
        Ok(Self {
            page_size,
            capacity: capacity_blocks,
            policy,
        })
    }
    pub fn run(&self, w: &Workload) -> Result<Metrics, String> {
        if w.version != 1 {
            return Err(format!("unsupported workload version {}", w.version));
        }
        let mut specs = w.requests.clone();
        specs.sort_by_key(|r| (r.arrival, r.id));
        let mut seen = BTreeSet::new();
        if specs.iter().any(|r| !seen.insert(r.id)) {
            return Err("request ids must be unique".into());
        }
        if specs.iter().any(|r| r.prompt_tokens == 0) {
            return Err("prompt_tokens must be positive".into());
        }
        let by_id: BTreeMap<u64, RequestSpec> = specs.iter().map(|r| (r.id, r.clone())).collect();
        let mut events = Vec::new();
        for r in &specs {
            events.push((r.arrival, true, r.id));
            let end = r.arrival + 1 + r.decode_tokens as u64;
            events.push((end, false, r.id));
            if let Some(c) = r.cancel_at {
                if c < end && c >= r.arrival {
                    events.push((c, false, r.id));
                }
            }
        }
        events.sort_by_key(|e| (e.0, e.1, e.2));
        let mut free: BTreeSet<usize> = (0..self.capacity).collect();
        let mut active: BTreeMap<u64, Active> = BTreeMap::new();
        let mut m = Metrics {
            page_size: self.page_size,
            capacity_blocks: self.capacity,
            allocated_tokens: 0,
            live_tokens: 0,
            internal_fragmentation_tokens: 0,
            peak_blocks: 0,
            rejected_requests: 0,
            completed_requests: 0,
            cancelled_requests: 0,
            completion_latency_total: 0,
        };
        for (time, arrival, id) in events {
            let r = &by_id[&id];
            if !arrival {
                if let Some(a) = active.remove(&id) {
                    for b in a.blocks {
                        free.insert(b);
                    }
                    m.live_tokens -= a.live as u64;
                    if r.cancel_at == Some(time) {
                        m.cancelled_requests += 1
                    } else {
                        m.completed_requests += 1;
                        m.completion_latency_total += time - a.started;
                    }
                }
                continue;
            }
            let required = (r.prompt_tokens as usize + r.decode_tokens as usize)
                .div_ceil(self.page_size as usize);
            let initial = (r.prompt_tokens as usize).div_ceil(self.page_size as usize);
            let mut extra = required.saturating_sub(initial);
            if free.len() < initial + extra && matches!(self.policy, AdmissionPolicy::EvictOldest) {
                while free.len() < initial + extra {
                    if let Some(v) = active
                        .iter()
                        .min_by_key(|(_, a)| a.started)
                        .map(|(k, _)| *k)
                    {
                        let a = active.remove(&v).unwrap();
                        for b in a.blocks {
                            free.insert(b);
                        }
                        m.live_tokens -= a.live as u64;
                        m.cancelled_requests += 1;
                    } else {
                        break;
                    }
                }
            }
            if free.len() < initial {
                m.rejected_requests += 1;
                continue;
            }
            extra = extra.min(free.len() - initial);
            let count = initial + extra;
            if free.len() < count {
                m.rejected_requests += 1;
                continue;
            }
            let blocks: Vec<usize> = free.iter().take(count).copied().collect();
            for b in &blocks {
                free.remove(b);
            }
            active.insert(
                id,
                Active {
                    blocks,
                    live: r.prompt_tokens,
                    started: time,
                },
            );
            m.live_tokens += r.prompt_tokens as u64;
            m.peak_blocks = m.peak_blocks.max(self.capacity - free.len());
        }
        m.allocated_tokens = (self.capacity - free.len()) as u64 * self.page_size as u64;
        m.internal_fragmentation_tokens = m.allocated_tokens.saturating_sub(m.live_tokens);
        Ok(m)
    }
}
pub fn seeded_workload(seed: u64, count: u32) -> Workload {
    let mut x = seed;
    let mut requests = Vec::new();
    for id in 0..count as u64 {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let arrival = (x >> 32) % 20;
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let prompt = ((x >> 32) % 48 + 1) as u32;
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let decode = ((x >> 32) % 12) as u32;
        requests.push(RequestSpec {
            id,
            arrival,
            prompt_tokens: prompt,
            decode_tokens: decode,
            cancel_at: None,
        });
    }
    Workload {
        version: 1,
        requests,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allocation_fixture() {
        let w = Workload {
            version: 1,
            requests: vec![RequestSpec {
                id: 1,
                arrival: 0,
                prompt_tokens: 5,
                decode_tokens: 0,
                cancel_at: None,
            }],
        };
        let m = Simulator::new(4, 4, AdmissionPolicy::Reject)
            .unwrap()
            .run(&w)
            .unwrap();
        assert_eq!(m.peak_blocks, 2);
        assert_eq!(m.completed_requests, 1);
        assert_eq!(m.allocated_tokens, 0);
    }
    #[test]
    fn seeded_replay_is_identical() {
        let w = seeded_workload(42, 25);
        let s = Simulator::new(8, 64, AdmissionPolicy::Reject).unwrap();
        assert_eq!(s.run(&w).unwrap(), s.run(&w).unwrap());
    }
}
