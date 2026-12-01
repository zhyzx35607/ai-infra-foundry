use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    Text,
    Image,
    Audio,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Capabilities {
    pub context_tokens: u32,
    #[serde(default)]
    pub max_output_tokens: u32,
    pub inputs: Vec<Modality>,
    pub outputs: Vec<Modality>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub json: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Endpoint {
    pub name: String,
    pub capabilities: Capabilities,
    pub input_price_per_mtok: f64,
    pub output_price_per_mtok: f64,
    pub latency_ms: u64,
    #[serde(default = "default_health")]
    pub health: f64,
}
fn default_health() -> f64 {
    1.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub input_tokens: u32,
    pub max_output_tokens: u32,
    pub input: Vec<Modality>,
    pub output: Vec<Modality>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub json: bool,
    #[serde(default)]
    pub max_cost: f64,
    #[serde(default)]
    pub max_latency_ms: u64,
    #[serde(default)]
    pub deadline_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Weights {
    pub latency: f64,
    pub cost: f64,
    pub health: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub schema_version: u32,
    pub endpoints: Vec<Endpoint>,
    pub weights: Weights,
    #[serde(default = "default_health_floor")]
    pub minimum_health: f64,
}
fn default_health_floor() -> f64 {
    0.0
}

#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub endpoint: String,
    pub estimated_cost: f64,
    pub latency_ms: u64,
    pub health: f64,
    pub score: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub schema_version: u32,
    pub request_id: String,
    pub selected: Option<String>,
    pub reason: String,
    pub candidates: Vec<Candidate>,
    pub excluded: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Snapshot { snapshot: Snapshot },
    Request { request: Request },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    pub requests: usize,
    pub selected: usize,
    pub excluded_requests: usize,
    pub estimated_cost: f64,
    pub estimated_latency_ms: u64,
}

impl Snapshot {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "unsupported schema_version {}",
                self.schema_version
            ));
        }
        let w = self.weights;
        if !finite_nonnegative(w.latency)
            || !finite_nonnegative(w.cost)
            || !finite_nonnegative(w.health)
            || w.latency + w.cost + w.health <= 0.0
        {
            return Err("weights must be finite, nonnegative, and have a positive sum".into());
        }
        if !finite_nonnegative(self.minimum_health) || self.minimum_health > 1.0 {
            return Err("minimum_health must be between zero and one".into());
        }
        if self.endpoints.is_empty() {
            return Err("at least one endpoint is required".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for e in &self.endpoints {
            if e.name.trim().is_empty() || !names.insert(&e.name) {
                return Err(format!(
                    "endpoint name is empty or duplicated: {:?}",
                    e.name
                ));
            }
            if e.capabilities.context_tokens == 0
                || e.latency_ms == 0
                || !finite_nonnegative(e.input_price_per_mtok)
                || !finite_nonnegative(e.output_price_per_mtok)
                || !finite_nonnegative(e.health)
                || e.health > 1.0
            {
                return Err(format!(
                    "endpoint {:?} has invalid limits or signals",
                    e.name
                ));
            }
            if e.capabilities.inputs.is_empty() || e.capabilities.outputs.is_empty() {
                return Err(format!(
                    "endpoint {:?} must declare input and output modalities",
                    e.name
                ));
            }
        }
        Ok(())
    }
}

pub fn decide(snapshot: &Snapshot, request: &Request) -> Result<Decision, String> {
    snapshot.validate()?;
    let mut d = Decision {
        schema_version: SCHEMA_VERSION,
        request_id: request.id.clone(),
        selected: None,
        reason: "no endpoint satisfies the request constraints".into(),
        candidates: Vec::new(),
        excluded: BTreeMap::new(),
    };
    if request.id.trim().is_empty()
        || !finite_nonnegative(request.max_cost)
        || request
            .input_tokens
            .checked_add(request.max_output_tokens)
            .is_none()
    {
        return Err("request contains an invalid id, token count, or cost limit".into());
    }
    let mut viable = Vec::new();
    for e in &snapshot.endpoints {
        let why = exclusion_reason(e, request, snapshot.minimum_health);
        if let Some(reason) = why {
            d.excluded.insert(e.name.clone(), reason);
            continue;
        }
        let cost = (f64::from(request.input_tokens) * e.input_price_per_mtok
            + f64::from(request.max_output_tokens) * e.output_price_per_mtok)
            / 1_000_000.0;
        if request.max_cost > 0.0 && cost > request.max_cost {
            d.excluded.insert(
                e.name.clone(),
                "estimated cost exceeds request limit".into(),
            );
            continue;
        }
        if request.max_latency_ms > 0 && e.latency_ms > request.max_latency_ms {
            d.excluded.insert(
                e.name.clone(),
                "estimated latency exceeds request limit".into(),
            );
            continue;
        }
        viable.push((e, cost));
    }
    let max_cost = viable.iter().map(|(_, cost)| *cost).fold(0.0_f64, f64::max);
    let max_latency = viable
        .iter()
        .map(|(e, _)| e.latency_ms)
        .max()
        .unwrap_or(1)
        .max(1);
    let weight_sum = snapshot.weights.latency + snapshot.weights.cost + snapshot.weights.health;
    d.candidates = viable
        .into_iter()
        .map(|(e, cost)| Candidate {
            endpoint: e.name.clone(),
            estimated_cost: cost,
            latency_ms: e.latency_ms,
            health: e.health,
            score: (snapshot.weights.cost * if max_cost > 0.0 { cost / max_cost } else { 0.0 }
                + snapshot.weights.latency * e.latency_ms as f64 / max_latency as f64
                + snapshot.weights.health * (1.0 - e.health))
                / weight_sum,
        })
        .collect();
    d.candidates.sort_by(|a, b| {
        a.score
            .total_cmp(&b.score)
            .then_with(|| a.endpoint.cmp(&b.endpoint))
    });
    if let Some(first) = d.candidates.first() {
        d.selected = Some(first.endpoint.clone());
        d.reason =
            "lowest weighted normalized cost, latency, and health score; endpoint name breaks ties"
                .into();
    }
    Ok(d)
}

fn exclusion_reason(e: &Endpoint, q: &Request, min_health: f64) -> Option<String> {
    if q.input_tokens.saturating_add(q.max_output_tokens) > e.capabilities.context_tokens {
        return Some("context limit exceeded".into());
    }
    if e.capabilities.max_output_tokens > 0
        && q.max_output_tokens > e.capabilities.max_output_tokens
    {
        return Some("output token limit exceeded".into());
    }
    if e.health < min_health {
        return Some("health below configured minimum".into());
    }
    for m in &q.input {
        if !e.capabilities.inputs.contains(m) {
            return Some(format!("input modality unsupported: {m:?}").to_lowercase());
        }
    }
    for m in &q.output {
        if !e.capabilities.outputs.contains(m) {
            return Some(format!("output modality unsupported: {m:?}").to_lowercase());
        }
    }
    if q.tools && !e.capabilities.tools {
        return Some("tool calling unsupported".into());
    }
    if q.json && !e.capabilities.json {
        return Some("structured JSON output unsupported".into());
    }
    None
}
fn finite_nonnegative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

pub fn parse_jsonl(input: &str) -> Result<(Vec<Decision>, Summary), String> {
    let mut snapshot: Option<Snapshot> = None;
    let mut decisions = Vec::new();
    let mut summary = Summary::default();
    for (line_index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: Record =
            serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_index + 1))?;
        match record {
            Record::Snapshot { snapshot: value } => {
                value
                    .validate()
                    .map_err(|e| format!("line {}: {e}", line_index + 1))?;
                snapshot = Some(value);
            }
            Record::Request { request } => {
                let current = snapshot.as_ref().ok_or_else(|| {
                    format!("line {}: snapshot must precede requests", line_index + 1)
                })?;
                let decision = decide(current, &request)
                    .map_err(|e| format!("line {}: {e}", line_index + 1))?;
                summary.requests += 1;
                if let Some(selected) = &decision.selected {
                    summary.selected += 1;
                    let candidate = decision
                        .candidates
                        .iter()
                        .find(|c| &c.endpoint == selected)
                        .expect("selected candidate exists");
                    summary.estimated_cost += candidate.estimated_cost;
                    summary.estimated_latency_ms = summary
                        .estimated_latency_ms
                        .saturating_add(candidate.latency_ms);
                } else {
                    summary.excluded_requests += 1;
                }
                decisions.push(decision);
            }
        }
    }
    if snapshot.is_none() {
        return Err("JSONL input does not contain a snapshot".into());
    }
    Ok((decisions, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Snapshot {
        Snapshot {
            schema_version: 1,
            weights: Weights {
                latency: 0.3,
                cost: 0.6,
                health: 0.1,
            },
            minimum_health: 0.5,
            endpoints: vec![
                Endpoint {
                    name: "zeta".into(),
                    capabilities: Capabilities {
                        context_tokens: 8192,
                        max_output_tokens: 512,
                        inputs: vec![Modality::Text],
                        outputs: vec![Modality::Text],
                        tools: true,
                        json: true,
                    },
                    input_price_per_mtok: 1.0,
                    output_price_per_mtok: 2.0,
                    latency_ms: 100,
                    health: 1.0,
                },
                Endpoint {
                    name: "alpha".into(),
                    capabilities: Capabilities {
                        context_tokens: 8192,
                        max_output_tokens: 512,
                        inputs: vec![Modality::Text, Modality::Image],
                        outputs: vec![Modality::Text],
                        tools: true,
                        json: true,
                    },
                    input_price_per_mtok: 3.0,
                    output_price_per_mtok: 4.0,
                    latency_ms: 40,
                    health: 0.8,
                },
            ],
        }
    }
    fn request() -> Request {
        Request {
            id: "r1".into(),
            input_tokens: 100,
            max_output_tokens: 50,
            input: vec![Modality::Text],
            output: vec![Modality::Text],
            tools: false,
            json: false,
            max_cost: 0.0,
            max_latency_ms: 0,
            deadline_ms: 1000,
        }
    }

    #[test]
    fn filters_constraints_and_scores_deterministically() {
        let mut req = request();
        req.input = vec![Modality::Image];
        let d = decide(&fixture(), &req).unwrap();
        assert_eq!(d.selected.as_deref(), Some("alpha"));
        assert_eq!(
            d.excluded.get("zeta").map(String::as_str),
            Some("input modality unsupported: image")
        );
        let first = serde_json::to_vec(&decide(&fixture(), &request()).unwrap()).unwrap();
        let second = serde_json::to_vec(&decide(&fixture(), &request()).unwrap()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn rejects_invalid_schema_and_enforces_health_and_limits() {
        let mut s = fixture();
        s.schema_version = 2;
        assert!(s.validate().is_err());
        let mut s = fixture();
        s.minimum_health = 0.9;
        let d = decide(&s, &request()).unwrap();
        assert_eq!(
            d.excluded.get("alpha").map(String::as_str),
            Some("health below configured minimum")
        );
        let mut req = request();
        req.max_cost = 0.0001;
        assert!(decide(&fixture(), &req).unwrap().selected.is_none());
    }
}
