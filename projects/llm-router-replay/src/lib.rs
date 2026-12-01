use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Capability { Text, Image, Audio, Tools, Json }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub schema_version: u32,
    pub id: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)] pub required: BTreeSet<Capability>,
    #[serde(default)] pub max_cost_micros: Option<u64>,
    #[serde(default)] pub max_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Endpoint {
    pub name: String,
    pub capabilities: BTreeSet<Capability>,
    pub max_context_tokens: u32,
    pub max_output_tokens: u32,
    pub cost_per_input_token_micros: u64,
    pub cost_per_output_token_micros: u64,
    pub latency_ms: u64,
    pub health_milli: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Weights { pub cost: u32, pub latency: u32, pub health: u32 }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Policy {
    pub schema_version: u32,
    pub revision: String,
    pub endpoints: Vec<Endpoint>,
    pub weights: Weights,
    #[serde(default)] pub tie_break: TieBreak,
    #[serde(default)] pub minimum_health_milli: u16,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TieBreak { #[default] EndpointNameAscending }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ScoreBreakdown { pub cost: u64, pub latency: u64, pub health_penalty: u64, pub total: u64 }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CandidateScore { pub endpoint: String, pub estimated_cost_micros: u64, pub breakdown: ScoreBreakdown }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Decision {
    pub schema_version: u32, pub policy_revision: String, pub request_id: String,
    pub selected: Option<String>, pub candidates: Vec<CandidateScore>,
    pub rejected: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReplaySummary { pub policy_revision: String, pub requests: usize, pub selected: usize, pub rejected: usize, pub endpoint_counts: BTreeMap<String, usize> }

#[derive(Clone, Debug, Serialize)]
pub struct ReplayOutput { pub decisions: Vec<Decision>, pub summary: ReplaySummary }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Drift { pub request_id: String, pub before: Option<String>, pub after: Option<String>, pub endpoint_changed: bool, pub changed_constraints: Vec<String>, pub score_deltas: BTreeMap<String, i128>, pub attribution: Vec<String> }

#[derive(Clone, Debug, Serialize)]
pub struct Comparison { pub before_revision: String, pub after_revision: String, pub requests: usize, pub endpoint_changes: usize, pub rejection_changes: usize, pub drift_rate_ppm: u64, pub drifts: Vec<Drift> }

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION { return Err(format!("unsupported policy schema_version {}", self.schema_version)); }
        if self.revision.trim().is_empty() { return Err("policy revision must not be empty".into()); }
        if self.endpoints.is_empty() { return Err("policy must have at least one endpoint".into()); }
        if u64::from(self.weights.cost) + u64::from(self.weights.latency) + u64::from(self.weights.health) == 0 { return Err("at least one score weight must be positive".into()); }
        if self.minimum_health_milli > 1000 { return Err("minimum health must be <= 1000".into()); }
        let mut names = BTreeSet::new();
        for e in &self.endpoints {
            if e.name.trim().is_empty() || !names.insert(&e.name) { return Err(format!("empty or duplicate endpoint name {:?}", e.name)); }
            if e.max_context_tokens == 0 || e.max_output_tokens == 0 || e.latency_ms == 0 || e.health_milli > 1000 { return Err(format!("endpoint {:?} has invalid limits", e.name)); }
        }
        Ok(())
    }
}

pub fn evaluate(policy: &Policy, request: &Request) -> Result<Decision, String> {
    policy.validate()?;
    validate_request(request)?;
    let mut viable: Vec<(&Endpoint, u64)> = Vec::new();
    let mut rejected = BTreeMap::new();
    for endpoint in &policy.endpoints {
        let mut reasons = Vec::new();
        if request.input_tokens.saturating_add(request.output_tokens) > endpoint.max_context_tokens { reasons.push("context_limit".into()); }
        if request.output_tokens > endpoint.max_output_tokens { reasons.push("output_limit".into()); }
        if endpoint.health_milli < policy.minimum_health_milli { reasons.push("minimum_health".into()); }
        for capability in &request.required { if !endpoint.capabilities.contains(capability) { reasons.push(format!("missing_capability:{capability:?}").to_lowercase()); } }
        let cost = u64::from(request.input_tokens).checked_mul(endpoint.cost_per_input_token_micros)
            .and_then(|x| u64::from(request.output_tokens).checked_mul(endpoint.cost_per_output_token_micros).and_then(|y| x.checked_add(y)))
            .ok_or_else(|| format!("cost overflow for endpoint {}", endpoint.name))?;
        if request.max_cost_micros.is_some_and(|limit| cost > limit) { reasons.push("cost_budget".into()); }
        if request.max_latency_ms.is_some_and(|limit| endpoint.latency_ms > limit) { reasons.push("latency_budget".into()); }
        if reasons.is_empty() { viable.push((endpoint, cost)); } else { rejected.insert(endpoint.name.clone(), reasons); }
    }
    let max_cost = viable.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1);
    let max_latency = viable.iter().map(|(e, _)| e.latency_ms).max().unwrap_or(1).max(1);
    let weight_sum = u64::from(policy.weights.cost) + u64::from(policy.weights.latency) + u64::from(policy.weights.health);
    let mut candidates: Vec<CandidateScore> = viable.into_iter().map(|(e, cost)| {
        let cost_part = u64::from(policy.weights.cost) * cost * 1_000_000 / max_cost / weight_sum;
        let latency_part = u64::from(policy.weights.latency) * e.latency_ms * 1_000_000 / max_latency / weight_sum;
        let health_part = u64::from(policy.weights.health) * u64::from(1000 - e.health_milli) * 1000 / weight_sum;
        CandidateScore { endpoint: e.name.clone(), estimated_cost_micros: cost,
            breakdown: ScoreBreakdown { cost: cost_part, latency: latency_part, health_penalty: health_part, total: cost_part.saturating_add(latency_part).saturating_add(health_part) } }
    }).collect();
    candidates.sort_by(|a,b| a.breakdown.total.cmp(&b.breakdown.total).then_with(|| a.endpoint.cmp(&b.endpoint)));
    let selected = candidates.first().map(|c| c.endpoint.clone());
    Ok(Decision { schema_version: SCHEMA_VERSION, policy_revision: policy.revision.clone(), request_id: request.id.clone(), selected, candidates, rejected })
}

fn validate_request(r: &Request) -> Result<(), String> {
    if r.schema_version != SCHEMA_VERSION { return Err(format!("unsupported request schema_version {}", r.schema_version)); }
    if r.id.trim().is_empty() || r.input_tokens == 0 || r.output_tokens == 0 || r.input_tokens.checked_add(r.output_tokens).is_none() { return Err("request id and token budgets must be valid and positive".into()); }
    Ok(())
}

pub fn parse_requests(input: &str, max_requests: usize) -> Result<Vec<Request>, String> {
    let mut requests = Vec::new(); let mut ids = BTreeSet::new();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        if requests.len() >= max_requests { return Err(format!("request limit exceeded ({max_requests})")); }
        let r: Request = serde_json::from_str(line).map_err(|e| format!("line {}: {e}", index + 1))?;
        validate_request(&r).map_err(|e| format!("line {}: {e}", index + 1))?;
        if !ids.insert(r.id.clone()) { return Err(format!("line {}: duplicate request id {:?}", index + 1, r.id)); }
        requests.push(r);
    }
    Ok(requests)
}

pub fn parse_policy(input: &str) -> Result<Policy, String> {
    let p: Policy = serde_json::from_str(input).map_err(|e| format!("invalid policy JSON: {e}"))?; p.validate()?; Ok(p)
}

pub fn replay(policy: &Policy, requests: &[Request]) -> Result<ReplayOutput, String> {
    let decisions: Vec<_> = requests.iter().map(|r| evaluate(policy, r)).collect::<Result<_,_>>()?;
    let mut counts = BTreeMap::new();
    for d in &decisions { if let Some(name) = &d.selected { *counts.entry(name.clone()).or_insert(0) += 1; } }
    let selected = decisions.iter().filter(|d| d.selected.is_some()).count();
    Ok(ReplayOutput { summary: ReplaySummary { policy_revision: policy.revision.clone(), requests: decisions.len(), selected, rejected: decisions.len()-selected, endpoint_counts: counts }, decisions })
}

pub fn compare(before_policy: &Policy, after_policy: &Policy, requests: &[Request]) -> Result<Comparison, String> {
    let mut drifts = Vec::new(); let mut endpoint_changes = 0; let mut rejection_changes = 0;
    for request in requests {
        let before = evaluate(before_policy, request)?; let after = evaluate(after_policy, request)?;
        let endpoint_changed = before.selected != after.selected;
        if endpoint_changed { endpoint_changes += 1; }
        let mut changed_constraints = Vec::new();
        for name in before.rejected.keys().chain(after.rejected.keys()).collect::<BTreeSet<_>>() {
            if before.rejected.get(name) != after.rejected.get(name) { changed_constraints.push((*name).clone()); }
        }
        if !changed_constraints.is_empty() { rejection_changes += 1; }
        let before_scores: BTreeMap<_,_> = before.candidates.iter().map(|c| (c.endpoint.clone(), c.breakdown.total)).collect();
        let after_scores: BTreeMap<_,_> = after.candidates.iter().map(|c| (c.endpoint.clone(), c.breakdown.total)).collect();
        let score_deltas = before_scores.keys().chain(after_scores.keys()).collect::<BTreeSet<_>>().into_iter().filter_map(|n| {
            let x = i128::from(*after_scores.get(n).unwrap_or(&0)) - i128::from(*before_scores.get(n).unwrap_or(&0));
            if x != 0 { Some(((*n).clone(), x)) } else { None }
        }).collect::<BTreeMap<_,_>>();
        let mut attribution = Vec::new();
        if !changed_constraints.is_empty() { attribution.push("constraints_changed".into()); }
        if !score_deltas.is_empty() { attribution.push("scores_changed".into()); }
        if before_policy.tie_break != after_policy.tie_break { attribution.push("tie_break_changed".into()); }
        if endpoint_changed { attribution.push("selected_endpoint_changed".into()); }
        if endpoint_changed || !changed_constraints.is_empty() || !score_deltas.is_empty() || before_policy.tie_break != after_policy.tie_break {
            drifts.push(Drift { request_id: request.id.clone(), before: before.selected, after: after.selected, endpoint_changed, changed_constraints, score_deltas, attribution });
        }
    }
    let n = requests.len();
    Ok(Comparison { before_revision: before_policy.revision.clone(), after_revision: after_policy.revision.clone(), requests: n, endpoint_changes, rejection_changes, drift_rate_ppm: if n == 0 { 0 } else { (endpoint_changes as u64 * 1_000_000) / n as u64 }, drifts })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture_policy(revision: &str, latency_weight: u32) -> Policy {
        let text: BTreeSet<_> = [Capability::Text].into_iter().collect();
        Policy { schema_version: 1, revision: revision.into(), endpoints: vec![
            Endpoint { name: "alpha".into(), capabilities: text.clone(), max_context_tokens: 8192, max_output_tokens: 2048, cost_per_input_token_micros: 1, cost_per_output_token_micros: 1, latency_ms: 90, health_milli: 990 },
            Endpoint { name: "beta".into(), capabilities: text, max_context_tokens: 8192, max_output_tokens: 2048, cost_per_input_token_micros: 2, cost_per_output_token_micros: 2, latency_ms: 30, health_milli: 990 },
        ], weights: Weights { cost: 1, latency: latency_weight, health: 0 }, tie_break: TieBreak::default(), minimum_health_milli: 0 }
    }
    #[test]
    fn policy_revision_comparison_attributes_score_and_selection_drift() {
        let request = Request { schema_version: 1, id: "r1".into(), input_tokens: 20, output_tokens: 10, required: [Capability::Text].into_iter().collect(), max_cost_micros: None, max_latency_ms: None };
        let before = fixture_policy("v1", 0); let after = fixture_policy("v2", 100);
        let cmp = compare(&before, &after, &[request]).unwrap();
        assert_eq!(cmp.endpoint_changes, 1);
        assert!(cmp.drifts[0].attribution.contains(&"scores_changed".into()));
        assert_eq!(cmp.drifts[0].before.as_deref(), Some("alpha"));
        assert_eq!(cmp.drifts[0].after.as_deref(), Some("beta"));
    }

    #[test]
    fn stable_scoring_rejects_with_explanations() {
        let mut p = fixture_policy("v1", 1); p.endpoints[1].capabilities.clear();
        let q = Request { schema_version: 1, id: "r".into(), input_tokens: 3, output_tokens: 4, required: [Capability::Text].into_iter().collect(), max_cost_micros: None, max_latency_ms: None };
        let d = evaluate(&p, &q).unwrap();
        assert_eq!(d.selected.as_deref(), Some("alpha"));
        assert!(d.rejected["beta"][0].starts_with("missing_capability"));
    }
}
