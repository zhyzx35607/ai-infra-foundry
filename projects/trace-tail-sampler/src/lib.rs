use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub attributes: HashMap<String, Value>,
    #[serde(default)]
    pub sampled_end: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Unset,
    Ok,
    Error,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Policy {
    Error,
    Latency { min_ms: u64 },
    Attribute { key: String, equals: Value },
    Probabilistic { rate: f64, seed: u64 },
    Any { policies: Vec<Policy> },
    All { policies: Vec<Policy> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub policy: Policy,
    pub max_traces: usize,
    pub max_bytes: usize,
    pub ttl_ms: u64,
    #[serde(default = "default_incomplete")]
    pub incomplete: IncompleteBehavior,
}
fn default_incomplete() -> IncompleteBehavior {
    IncompleteBehavior::Sample
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteBehavior {
    Sample,
    Drop,
}
impl Default for IncompleteBehavior {
    fn default() -> Self {
        Self::Sample
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Decision {
    pub trace_id: String,
    pub sampled: bool,
    pub reason: String,
    pub spans: usize,
    pub incomplete: bool,
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub retained_bytes: usize,
    pub sampled_traces: u64,
    pub dropped_traces: u64,
    pub incomplete_traces: u64,
    pub evictions: u64,
    pub expirations: u64,
}

struct Trace {
    spans: Vec<Span>,
    bytes: usize,
    first_ms: u64,
    last_ms: u64,
}
pub struct Sampler {
    config: Config,
    traces: HashMap<String, Trace>,
    pub stats: Stats,
}

impl Sampler {
    pub fn new(config: Config) -> Result<Self, String> {
        if config.max_traces == 0 || config.max_bytes == 0 {
            return Err("limits must be positive".into());
        }
        validate(&config.policy)?;
        Ok(Self {
            config,
            traces: HashMap::new(),
            stats: Stats::default(),
        })
    }
    pub fn ingest(&mut self, span: Span) -> Vec<Decision> {
        let mut out = self.expire(span.timestamp_ms);
        let id = span.trace_id.clone();
        let bytes = serde_json::to_vec(&span).map_or(0, |v| v.len());
        if bytes > self.config.max_bytes {
            let d = Decision {
                trace_id: id,
                sampled: matches!(self.config.incomplete, IncompleteBehavior::Sample),
                reason: "oversized_span_incomplete".into(),
                spans: 1,
                incomplete: true,
            };
            self.account(&d);
            out.push(d);
            return out;
        }
        while ((!self.traces.contains_key(&id) && self.traces.len() >= self.config.max_traces)
            || self.stats.retained_bytes.saturating_add(bytes) > self.config.max_bytes)
            && !self.traces.is_empty()
        {
            if let Some(d) = self.evict_oldest() {
                out.push(d);
            } else {
                break;
            }
        }
        let trace = self.traces.entry(id.clone()).or_insert_with(|| Trace {
            spans: Vec::new(),
            bytes: 0,
            first_ms: span.timestamp_ms,
            last_ms: span.timestamp_ms,
        });
        trace.bytes += bytes;
        trace.last_ms = trace.last_ms.max(span.timestamp_ms);
        trace.spans.push(span.clone());
        self.stats.retained_bytes += bytes;
        if span.sampled_end {
            if let Some(t) = self.traces.remove(&id) {
                self.stats.retained_bytes -= t.bytes;
                out.push(self.decide(id, t, false));
            }
        }
        out
    }
    pub fn flush(&mut self) -> Vec<Decision> {
        let traces = std::mem::take(&mut self.traces);
        self.stats.retained_bytes = 0;
        traces
            .into_iter()
            .map(|(id, t)| self.decide(id, t, true))
            .collect()
    }
    fn expire(&mut self, now: u64) -> Vec<Decision> {
        let ids: Vec<_> = self
            .traces
            .iter()
            .filter(|(_, t)| now.saturating_sub(t.last_ms) > self.config.ttl_ms)
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                self.traces.remove(&id).map(|t| {
                    self.stats.retained_bytes -= t.bytes;
                    self.stats.expirations += 1;
                    self.decide(id, t, true)
                })
            })
            .collect()
    }
    fn evict_oldest(&mut self) -> Option<Decision> {
        let oldest = self
            .traces
            .iter()
            .min_by_key(|(_, t)| (t.first_ms, t.last_ms))
            .map(|(id, _)| id.clone());
        if let Some(id) = oldest {
            if let Some(t) = self.traces.remove(&id) {
                self.stats.retained_bytes -= t.bytes;
                self.stats.evictions += 1;
                return Some(self.decide(id, t, true));
            }
        }
        None
    }
    fn decide(&mut self, id: String, trace: Trace, incomplete: bool) -> Decision {
        let matched = trace
            .spans
            .iter()
            .any(|s| evaluate(&self.config.policy, s, &id));
        let sampled = if incomplete {
            matches!(self.config.incomplete, IncompleteBehavior::Sample) || matched
        } else {
            matched
        };
        let reason = if incomplete {
            if sampled {
                "incomplete_sampled"
            } else {
                "incomplete_dropped"
            }
        } else if matched {
            "policy_match"
        } else {
            "policy_fallback_drop"
        };
        let d = Decision {
            trace_id: id,
            sampled,
            reason: reason.into(),
            spans: trace.spans.len(),
            incomplete,
        };
        self.account(&d);
        d
    }
    fn account(&mut self, d: &Decision) {
        if d.incomplete {
            self.stats.incomplete_traces += 1;
        }
        if d.sampled {
            self.stats.sampled_traces += 1;
        } else {
            self.stats.dropped_traces += 1;
        }
    }
}
fn validate(p: &Policy) -> Result<(), String> {
    match p {
        Policy::Probabilistic { rate, .. } if !(0.0..=1.0).contains(rate) => {
            Err("probability rate must be between 0 and 1".into())
        }
        Policy::Any { policies } | Policy::All { policies } => {
            for p in policies {
                validate(p)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
fn evaluate(p: &Policy, s: &Span, id: &str) -> bool {
    match p {
        Policy::Error => s.status == Status::Error,
        Policy::Latency { min_ms } => s.duration_ms >= *min_ms,
        Policy::Attribute { key, equals } => s.attributes.get(key) == Some(equals),
        Policy::Probabilistic { rate, seed } => hash(id, *seed) as f64 / (u64::MAX as f64) <= *rate,
        Policy::Any { policies } => policies.iter().any(|p| evaluate(p, s, id)),
        Policy::All { policies } => policies.iter().all(|p| evaluate(p, s, id)),
    }
}
fn hash(s: &str, seed: u64) -> u64 {
    s.bytes().fold(14695981039346656037u64 ^ seed, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(1099511628211)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(id: &str, end: bool, status: Status) -> Span {
        Span {
            trace_id: id.into(),
            span_id: "s".into(),
            timestamp_ms: 10,
            duration_ms: 30,
            status,
            attributes: HashMap::new(),
            sampled_end: end,
        }
    }
    fn config() -> Config {
        Config {
            policy: Policy::Any {
                policies: vec![Policy::Error, Policy::Latency { min_ms: 20 }],
            },
            max_traces: 2,
            max_bytes: 4096,
            ttl_ms: 100,
            incomplete: IncompleteBehavior::Drop,
        }
    }
    #[test]
    fn retains_until_end_and_uses_final_policy() {
        let mut s = Sampler::new(config()).unwrap();
        assert!(s.ingest(span("a", false, Status::Error)).is_empty());
        let d = s.ingest(span("a", true, Status::Unset));
        assert!(d[0].sampled);
        assert_eq!(d[0].spans, 2);
    }
    #[test]
    fn expiry_is_explicitly_incomplete_and_accounted() {
        let mut s = Sampler::new(config()).unwrap();
        s.ingest(span("a", false, Status::Unset));
        let mut late = span("b", false, Status::Unset);
        late.timestamp_ms = 200;
        let d = s.ingest(late);
        assert_eq!(d[0].reason, "incomplete_dropped");
        assert_eq!(s.stats.evictions, 1);
    }
    #[test]
    fn count_limit_evicts_and_caps_retained_state() {
        let mut s = Sampler::new(config()).unwrap();
        s.ingest(span("a", false, Status::Unset));
        s.ingest(span("b", false, Status::Unset));
        s.ingest(span("c", false, Status::Unset));
        assert_eq!(s.traces.len(), 2);
        assert_eq!(s.stats.evictions, 1);
    }
}
