use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_ENDPOINTS: usize = 1024;
pub const MAX_CAPABILITIES: usize = 64;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_LATENCY_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub model: String,
    pub latency_budget_ms: u64,
    #[serde(default)]
    pub required_capabilities: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
    pub health: Health,
    pub telemetry: Telemetry,
    pub capacity_units: u32,
    pub cost_micros_per_1k_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health { Healthy, Degraded, Unhealthy }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Telemetry {
    pub observed_latency_ms: u64,
    pub observed_at_ms: u64,
    #[serde(default = "default_alpha_milli")]
    pub alpha_milli: u16,
    #[serde(default)]
    pub ewma_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_stale_after")]
    pub stale_after_ms: u64,
    #[serde(default)]
    pub allow_stale_telemetry: bool,
    #[serde(default = "default_degraded_capacity")]
    pub degraded_min_capacity_units: u32,
}
impl Default for Config {
    fn default() -> Self { Self { stale_after_ms: default_stale_after(), allow_stale_telemetry: false, degraded_min_capacity_units: default_degraded_capacity() } }
}
fn default_alpha_milli() -> u16 { 250 }
fn default_stale_after() -> u64 { 30_000 }
fn default_degraded_capacity() -> u32 { 1 }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Decision {
    pub selected: Option<String>,
    pub candidates: Vec<CandidateDecision>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CandidateDecision {
    pub endpoint: String,
    pub eligible: bool,
    pub estimated_latency_ms: u64,
    pub score: Option<u128>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub now_ms: u64,
    pub request: Request,
    pub endpoints: Vec<Endpoint>,
    #[serde(default)]
    pub config: Config,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ValidationError(pub String);
impl std::fmt::Display for ValidationError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for ValidationError {}

fn valid_name(value: &str) -> bool { !value.is_empty() && value.len() <= MAX_NAME_BYTES && value.trim() == value && !value.chars().any(char::is_control) }
impl Scenario {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !valid_name(&self.request.id) || !valid_name(&self.request.model) { return Err(ValidationError("request id and model must be nonempty bounded names".into())); }
        if self.request.latency_budget_ms == 0 || self.request.latency_budget_ms > MAX_LATENCY_MS { return Err(ValidationError("latency_budget_ms out of bounds".into())); }
        if self.request.required_capabilities.len() > MAX_CAPABILITIES || self.request.required_capabilities.iter().any(|x| !valid_name(x)) { return Err(ValidationError("invalid required capabilities".into())); }
        if self.endpoints.is_empty() || self.endpoints.len() > MAX_ENDPOINTS { return Err(ValidationError("endpoint count out of bounds".into())); }
        if self.config.stale_after_ms == 0 || self.config.stale_after_ms > MAX_LATENCY_MS { return Err(ValidationError("stale_after_ms out of bounds".into())); }
        let mut names = BTreeSet::new();
        for ep in &self.endpoints {
            if !valid_name(&ep.name) || !valid_name(&ep.model) || !names.insert(&ep.name) { return Err(ValidationError("invalid or duplicate endpoint name/model".into())); }
            if ep.capabilities.len() > MAX_CAPABILITIES || ep.capabilities.iter().any(|x| !valid_name(x)) { return Err(ValidationError(format!("invalid capabilities for {}", ep.name))); }
            if ep.telemetry.observed_latency_ms > MAX_LATENCY_MS || ep.telemetry.ewma_latency_ms.is_some_and(|v| v > MAX_LATENCY_MS) || ep.telemetry.alpha_milli == 0 || ep.telemetry.alpha_milli > 1000 { return Err(ValidationError(format!("invalid telemetry for {}", ep.name))); }
            if ep.capacity_units > 1_000_000 || ep.cost_micros_per_1k_tokens > 1_000_000_000 { return Err(ValidationError(format!("capacity or cost out of bounds for {}", ep.name))); }
        }
        Ok(())
    }
}

/// Updates an integer EWMA without overflow; alpha is in thousandths.
pub fn ewma(previous_ms: Option<u64>, observation_ms: u64, alpha_milli: u16) -> u64 {
    let Some(previous) = previous_ms else { return observation_ms; };
    let a = u128::from(alpha_milli.min(1000));
    (((u128::from(previous) * (1000 - a)) + u128::from(observation_ms) * a + 500) / 1000) as u64
}

pub fn route(s: &Scenario) -> Result<Decision, ValidationError> {
    s.validate()?;
    let mut candidates = Vec::with_capacity(s.endpoints.len());
    for ep in &s.endpoints {
        let age = s.now_ms.saturating_sub(ep.telemetry.observed_at_ms);
        let from_future = ep.telemetry.observed_at_ms > s.now_ms;
        let stale = age > s.config.stale_after_ms;
        let estimate = if stale { ep.telemetry.ewma_latency_ms.unwrap_or(ep.telemetry.observed_latency_ms).max(ep.telemetry.observed_latency_ms) } else { ewma(ep.telemetry.ewma_latency_ms, ep.telemetry.observed_latency_ms, ep.telemetry.alpha_milli) };
        let mut reasons = Vec::new();
        if ep.model != s.request.model { reasons.push("model_mismatch".into()); }
        if !s.request.required_capabilities.is_subset(&ep.capabilities) { reasons.push("missing_capability".into()); }
        match ep.health { Health::Unhealthy => reasons.push("unhealthy".into()), Health::Degraded if ep.capacity_units < s.config.degraded_min_capacity_units => reasons.push("degraded_capacity_below_minimum".into()), _ => {} }
        if ep.capacity_units == 0 { reasons.push("no_capacity".into()); }
        if stale && !s.config.allow_stale_telemetry { reasons.push("stale_telemetry".into()); }
        if from_future { reasons.push("telemetry_from_future".into()); }
        if estimate > s.request.latency_budget_ms { reasons.push("latency_budget_exceeded".into()); }
        let eligible = reasons.is_empty();
        // Lower is better: latency dominates, with cost and a health penalty as stable tie-break factors.
        let score = eligible.then(|| u128::from(estimate) * 1_000_000 + u128::from(ep.cost_micros_per_1k_tokens) * 100 + if matches!(ep.health, Health::Degraded) { 10_000 } else { 0 });
        candidates.push(CandidateDecision { endpoint: ep.name.clone(), eligible, estimated_latency_ms: estimate, score, reasons });
    }
    candidates.sort_by(|a,b| a.endpoint.cmp(&b.endpoint));
    let selected = candidates.iter().filter(|c| c.eligible).min_by(|a,b| a.score.cmp(&b.score).then(a.endpoint.cmp(&b.endpoint))).map(|c| c.endpoint.clone());
    Ok(Decision { selected, candidates })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Scenario {
        Scenario { now_ms: 100_000, request: Request { id: "r1".into(), model: "m".into(), latency_budget_ms: 100, required_capabilities: ["json".into()].into() }, endpoints: vec![
            Endpoint { name:"fast".into(), model:"m".into(), capabilities:["json".into()].into(), health:Health::Healthy, telemetry:Telemetry { observed_latency_ms:30, observed_at_ms:99_999, alpha_milli:250, ewma_latency_ms:Some(34) }, capacity_units:10, cost_micros_per_1k_tokens:4 },
            Endpoint { name:"bad".into(), model:"m".into(), capabilities:["json".into()].into(), health:Health::Unhealthy, telemetry:Telemetry { observed_latency_ms:5, observed_at_ms:99_999, alpha_milli:250, ewma_latency_ms:None }, capacity_units:10, cost_micros_per_1k_tokens:1 },
            Endpoint { name:"wrong".into(), model:"other".into(), capabilities:[].into(), health:Health::Healthy, telemetry:Telemetry { observed_latency_ms:10, observed_at_ms:99_999, alpha_milli:250, ewma_latency_ms:None }, capacity_units:10, cost_micros_per_1k_tokens:1 },
        ], config:Config::default() }
    }
    #[test] fn deterministic_eligibility_and_stale_bound() {
        let s=fixture(); let first=route(&s).unwrap(); let second=route(&s).unwrap();
        assert_eq!(first,second); assert_eq!(first.selected.as_deref(),Some("fast"));
        assert!(first.candidates.iter().find(|c|c.endpoint=="bad").unwrap().reasons.contains(&"unhealthy".into()));
        assert!(first.candidates.iter().find(|c|c.endpoint=="wrong").unwrap().reasons.contains(&"missing_capability".into()));
        let mut stale=s; stale.endpoints[0].telemetry.observed_at_ms=0;
        let decision=route(&stale).unwrap(); let fast=decision.candidates.iter().find(|c|c.endpoint=="fast").unwrap();
        assert!(!fast.eligible); assert!(fast.estimated_latency_ms <= MAX_LATENCY_MS); assert!(fast.reasons.contains(&"stale_telemetry".into()));
    }
    #[test] fn ewma_is_rounded_and_bounded() { assert_eq!(ewma(Some(100),200,250),125); assert_eq!(ewma(None,200,250),200); }

    #[test]
    fn future_telemetry_is_ineligible_and_validation_is_bounded() {
        let mut scenario = fixture();
        scenario.endpoints[0].telemetry.observed_at_ms = scenario.now_ms + 1;
        let decision = route(&scenario).unwrap();
        let endpoint = decision.candidates.iter().find(|candidate| candidate.endpoint == "fast").unwrap();
        assert!(!endpoint.eligible);
        assert!(endpoint.reasons.contains(&"telemetry_from_future".into()));

        scenario.request.latency_budget_ms = MAX_LATENCY_MS + 1;
        assert!(scenario.validate().is_err());
    }
}
