use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::BufRead;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelGeometry {
    pub layers: u32,
    pub kv_heads: u32,
    pub head_dim: u32,
    #[serde(default = "default_bytes")]
    pub bytes_per_element: u32,
}

fn default_bytes() -> u32 {
    2
}

impl ModelGeometry {
    pub fn bytes_per_token(&self) -> Result<u64, SimError> {
        if self.layers == 0
            || self.kv_heads == 0
            || self.head_dim == 0
            || self.bytes_per_element == 0
        {
            return Err(SimError(
                "model geometry dimensions must be non-zero".into(),
            ));
        }
        u64::from(self.layers)
            .checked_mul(u64::from(self.kv_heads))
            .and_then(|v| v.checked_mul(u64::from(self.head_dim)))
            .and_then(|v| v.checked_mul(u64::from(self.bytes_per_element)))
            .and_then(|v| v.checked_mul(2))
            .ok_or_else(|| SimError("bytes per token overflow".into()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub arrival_ms: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    #[serde(default = "default_step")]
    pub generation_step_ms: u64,
}

fn default_step() -> u64 {
    1
}

impl Request {
    fn validate(&self) -> Result<(), SimError> {
        if self.id.is_empty() {
            return Err(SimError("request id must not be empty".into()));
        }
        if self.prompt_tokens == 0 {
            return Err(SimError(format!(
                "request {} prompt_tokens must be positive",
                self.id
            )));
        }
        if self.generation_tokens > 0 && self.generation_step_ms == 0 {
            return Err(SimError(format!(
                "request {} generation_step_ms must be positive",
                self.id
            )));
        }
        self.arrival_ms
            .checked_add(
                self.generation_tokens
                    .checked_mul(self.generation_step_ms)
                    .ok_or_else(|| SimError("request duration overflow".into()))?,
            )
            .ok_or_else(|| SimError("request completion time overflow".into()))?;
        Ok(())
    }
    fn finish_ms(&self) -> u64 {
        self.arrival_ms + self.generation_tokens * self.generation_step_ms
    }
    fn tokens_at(&self, time: u64) -> u64 {
        if time < self.arrival_ms {
            return 0;
        }
        let generated = (time - self.arrival_ms)
            .checked_div(self.generation_step_ms)
            .unwrap_or(self.generation_tokens)
            .min(self.generation_tokens);
        self.prompt_tokens + generated
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trace {
    pub model: ModelGeometry,
    pub requests: Vec<Request>,
}

pub fn parse_jsonl<R: BufRead>(reader: R) -> Result<Trace, SimError> {
    let mut model = None;
    let mut requests = Vec::new();
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| SimError(format!("line {}: {e}", line_no + 1)))?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&line)
            .map_err(|e| SimError(format!("line {}: {e}", line_no + 1)))?;
        if value.get("type").and_then(|v| v.as_str()) == Some("model") {
            if model.is_some() {
                return Err(SimError(format!(
                    "line {}: duplicate model record",
                    line_no + 1
                )));
            }
            model = Some(
                serde_json::from_value::<ModelGeometry>(value.get("model").cloned().ok_or_else(
                    || SimError(format!("line {}: model record needs model", line_no + 1)),
                )?)
                .map_err(|e| SimError(format!("line {}: {e}", line_no + 1)))?,
            );
        } else {
            let request: Request = serde_json::from_value(value)
                .map_err(|e| SimError(format!("line {}: {e}", line_no + 1)))?;
            request
                .validate()
                .map_err(|e| SimError(format!("line {}: {e}", line_no + 1)))?;
            requests.push(request);
        }
    }
    let model = model.ok_or_else(|| SimError("trace is missing a model record".into()))?;
    model.bytes_per_token()?;
    let mut ids = BTreeSet::new();
    for request in &requests {
        if !ids.insert(request.id.clone()) {
            return Err(SimError(format!("duplicate request id {}", request.id)));
        }
    }
    requests.sort_by(|a, b| a.arrival_ms.cmp(&b.arrival_ms).then(a.id.cmp(&b.id)));
    Ok(Trace { model, requests })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationPolicy {
    PerRequest,
    Global,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimConfig {
    pub block_size_tokens: u64,
    pub max_blocks: u64,
    pub max_requests: usize,
    pub allocation_policy: AllocationPolicy,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            block_size_tokens: 16,
            max_blocks: 1024,
            max_requests: usize::MAX,
            allocation_policy: AllocationPolicy::PerRequest,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Sample {
    pub time_ms: u64,
    pub active_requests: usize,
    pub resident_tokens: u64,
    pub allocated_blocks: u64,
    pub fragmentation_tokens: u64,
    pub utilization: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayReport {
    pub bytes_per_token: u64,
    pub capacity_tokens: u64,
    pub peak_resident_tokens: u64,
    pub peak_allocated_blocks: u64,
    pub peak_fragmentation_tokens: u64,
    pub rejected_requests: Vec<String>,
    pub timeline: Vec<Sample>,
    pub final_allocated_blocks: u64,
}

#[derive(Debug, Clone)]
struct Active {
    request: Request,
    accepted: bool,
}

pub fn replay(trace: &Trace, config: &SimConfig) -> Result<ReplayReport, SimError> {
    if config.block_size_tokens == 0 {
        return Err(SimError("block_size_tokens must be positive".into()));
    }
    let bytes_per_token = trace.model.bytes_per_token()?;
    let capacity_tokens = config
        .max_blocks
        .checked_mul(config.block_size_tokens)
        .ok_or_else(|| SimError("capacity overflow".into()))?;
    let mut times = BTreeSet::new();
    for req in &trace.requests {
        req.validate()?;
        times.insert(req.arrival_ms);
        times.insert(req.finish_ms());
        for step in 1..=req.generation_tokens {
            times.insert(req.arrival_ms + step * req.generation_step_ms);
        }
    }
    let arrivals: BTreeMap<u64, Vec<Request>> =
        trace
            .requests
            .iter()
            .cloned()
            .fold(BTreeMap::new(), |mut map, req| {
                map.entry(req.arrival_ms).or_default().push(req);
                map
            });
    let mut active: BTreeMap<String, Active> = BTreeMap::new();
    let mut rejected = Vec::new();
    let mut timeline = Vec::new();
    let mut peak_tokens = 0;
    let mut peak_blocks = 0;
    let mut peak_frag = 0;
    for time in times {
        active.retain(|_, item| item.request.finish_ms() > time);
        if let Some(batch) = arrivals.get(&time) {
            for req in batch {
                let reserved_blocks: u64 = active
                    .values()
                    .filter(|a| a.accepted)
                    .map(|a| {
                        div_ceil(
                            a.request.prompt_tokens + a.request.generation_tokens,
                            config.block_size_tokens,
                        )
                    })
                    .sum();
                let reserved_tokens: u64 = active
                    .values()
                    .filter(|a| a.accepted)
                    .map(|a| a.request.prompt_tokens + a.request.generation_tokens)
                    .sum();
                let can_admit = active.values().filter(|a| a.accepted).count()
                    < config.max_requests
                    && match config.allocation_policy {
                        AllocationPolicy::PerRequest => {
                            div_ceil(
                                req.prompt_tokens + req.generation_tokens,
                                config.block_size_tokens,
                            ) <= config.max_blocks.saturating_sub(reserved_blocks)
                        }
                        AllocationPolicy::Global => {
                            req.prompt_tokens + req.generation_tokens
                                <= capacity_tokens.saturating_sub(reserved_tokens)
                        }
                    };
                if can_admit {
                    active.insert(
                        req.id.clone(),
                        Active {
                            request: req.clone(),
                            accepted: true,
                        },
                    );
                } else {
                    rejected.push(req.id.clone());
                }
            }
        }
        let resident_tokens: u64 = active
            .values()
            .filter(|a| a.accepted)
            .map(|a| a.request.tokens_at(time))
            .sum();
        let allocated_blocks: u64 = active
            .values()
            .filter(|a| a.accepted)
            .map(|a| blocks(&a.request, time, config))
            .sum();
        let alloc_tokens = allocated_blocks
            .checked_mul(config.block_size_tokens)
            .ok_or_else(|| SimError("allocation overflow".into()))?;
        let fragmentation = alloc_tokens.saturating_sub(resident_tokens);
        if resident_tokens > capacity_tokens || allocated_blocks > config.max_blocks {
            return Err(SimError("occupancy invariant violated".into()));
        }
        peak_tokens = peak_tokens.max(resident_tokens);
        peak_blocks = peak_blocks.max(allocated_blocks);
        peak_frag = peak_frag.max(fragmentation);
        timeline.push(Sample {
            time_ms: time,
            active_requests: active.len(),
            resident_tokens,
            allocated_blocks,
            fragmentation_tokens: fragmentation,
            utilization: if capacity_tokens == 0 {
                0.0
            } else {
                resident_tokens as f64 / capacity_tokens as f64
            },
        });
    }
    Ok(ReplayReport {
        bytes_per_token,
        capacity_tokens,
        peak_resident_tokens: peak_tokens,
        peak_allocated_blocks: peak_blocks,
        peak_fragmentation_tokens: peak_frag,
        rejected_requests: rejected,
        timeline,
        final_allocated_blocks: active
            .values()
            .filter(|a| a.accepted)
            .map(|a| blocks(&a.request, a.request.finish_ms(), config))
            .sum(),
    })
}

fn blocks(req: &Request, time: u64, config: &SimConfig) -> u64 {
    div_ceil(req.tokens_at(time), config.block_size_tokens)
}
fn div_ceil(value: u64, divisor: u64) -> u64 {
    value / divisor + u64::from(!value.is_multiple_of(divisor))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepRow {
    pub max_blocks: u64,
    pub report: ReplayReport,
}

pub fn sweep(
    trace: &Trace,
    config: &SimConfig,
    capacities: &[u64],
) -> Result<Vec<SweepRow>, SimError> {
    capacities
        .iter()
        .map(|&max_blocks| {
            let mut candidate = config.clone();
            candidate.max_blocks = max_blocks;
            Ok(SweepRow {
                max_blocks,
                report: replay(trace, &candidate)?,
            })
        })
        .collect()
}

pub fn synthetic(seed: u64, count: usize, model: ModelGeometry) -> Trace {
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let requests = (0..count)
        .map(|index| Request {
            id: format!("req-{index:05}"),
            arrival_ms: (index as u64 * 3) + next() % 4,
            prompt_tokens: 8 + next() % 505,
            generation_tokens: 1 + next() % 96,
            generation_step_ms: 1 + next() % 4,
        })
        .collect();
    Trace { model, requests }
}

#[derive(Debug)]
pub struct SimError(pub String);
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_drains_and_never_exceeds_capacity() {
        let trace = Trace {
            model: ModelGeometry {
                layers: 2,
                kv_heads: 2,
                head_dim: 8,
                bytes_per_element: 2,
            },
            requests: vec![Request {
                id: "a".into(),
                arrival_ms: 0,
                prompt_tokens: 5,
                generation_tokens: 3,
                generation_step_ms: 2,
            }],
        };
        let report = replay(
            &trace,
            &SimConfig {
                block_size_tokens: 4,
                max_blocks: 4,
                max_requests: 2,
                allocation_policy: AllocationPolicy::PerRequest,
            },
        )
        .unwrap();
        assert_eq!(report.final_allocated_blocks, 0);
        assert!(report
            .timeline
            .iter()
            .all(|sample| sample.allocated_blocks <= 4 && sample.resident_tokens <= 16));
        assert_eq!(report.peak_resident_tokens, 7);
    }

    #[test]
    fn same_seed_has_same_workload_and_result() {
        let model = ModelGeometry {
            layers: 1,
            kv_heads: 1,
            head_dim: 8,
            bytes_per_element: 2,
        };
        let a = synthetic(42, 20, model.clone());
        let b = synthetic(42, 20, model);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(
            serde_json::to_string(&replay(&a, &SimConfig::default()).unwrap()).unwrap(),
            serde_json::to_string(&replay(&b, &SimConfig::default()).unwrap()).unwrap()
        );
    }
}
