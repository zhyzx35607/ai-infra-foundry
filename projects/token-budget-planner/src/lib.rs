use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub segments: Vec<Segment>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Segment {
    pub id: String,
    #[serde(default)]
    pub text: String,
    /// Estimate supplied by a tokenizer implementation for this model.
    pub tokens: u64,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub mandatory: bool,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

pub trait TokenizerEstimator {
    fn estimate(&self, model: &str, text: &str) -> Result<u64, PlanError>;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelBudget {
    pub model: String,
    pub context_tokens: u64,
    #[serde(default)]
    pub safety_margin: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm { Greedy, Knapsack }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rejection { pub request_id: String, pub segment_id: String, pub reason: String }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Decision { pub request_id: String, pub segment_id: String, pub tokens: u64, pub priority: i64, pub selected: bool, pub reason: String }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Plan {
    pub model: String,
    pub budget: u64,
    pub used_tokens: u64,
    pub utilization_per_mille: u64,
    pub selected: Vec<Decision>,
    pub rejected: Vec<Rejection>,
    pub decisions: Vec<Decision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError { EmptyModel, ZeroBudget, MarginExceedsContext, ArithmeticOverflow, DuplicateId(String), UnknownDependency(String), DependencyCycle, MandatoryExceedsBudget }
impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for PlanError {}

pub fn plan(requests: &[Request], budget: &ModelBudget, algorithm: Algorithm) -> Result<Plan, PlanError> {
    if budget.model.is_empty() { return Err(PlanError::EmptyModel); }
    if budget.context_tokens == 0 { return Err(PlanError::ZeroBudget); }
    let capacity = budget.context_tokens.checked_sub(budget.safety_margin).ok_or(PlanError::MarginExceedsContext)?;
    let mut items = Vec::new();
    let mut ids = BTreeSet::new();
    for request in requests {
        for segment in &request.segments {
            if !ids.insert(segment.id.clone()) { return Err(PlanError::DuplicateId(segment.id.clone())); }
            items.push((request.id.clone(), segment.clone()));
        }
    }
    let all: BTreeSet<String> = items.iter().map(|(_, s)| s.id.clone()).collect();
    for (_, s) in &items { for d in &s.dependencies { if !all.contains(d) { return Err(PlanError::UnknownDependency(d.clone())); } } }
    let mut chosen = BTreeSet::new();
    let mut remaining: BTreeMap<String, (String, Segment)> = items.iter().cloned().map(|(r,s)| (s.id.clone(),(r,s))).collect();
    let mut order = Vec::new();
    while !remaining.is_empty() {
        let ready = remaining.iter().find(|(_,(_,s))| s.dependencies.iter().all(|d| chosen.contains(d))).map(|(id,_)| id.clone());
        let Some(id) = ready else { return Err(PlanError::DependencyCycle); };
        let entry = remaining.remove(&id).unwrap(); order.push(entry.clone()); chosen.insert(id);
    }
    let mut selected_ids = BTreeSet::new();
    let mut used = 0u64;
    let mut candidates: Vec<_> = order.iter().filter(|(_,s)| !s.mandatory).cloned().collect();
    if algorithm == Algorithm::Knapsack {
        candidates.sort_by(|a,b| b.1.priority.cmp(&a.1.priority).then_with(|| a.1.tokens.cmp(&b.1.tokens)).then_with(|| a.1.id.cmp(&b.1.id)));
    }
    for (request, s) in order.iter().filter(|(_,s)| s.mandatory) {
        used = used.checked_add(s.tokens).ok_or(PlanError::ArithmeticOverflow)?;
        selected_ids.insert(s.id.clone());
        let _ = request;
    }
    if used > capacity { return Err(PlanError::MandatoryExceedsBudget); }
    // Dependencies are atomic: a candidate is considered only after its prerequisites.
    for (_, s) in &candidates {
        if !s.dependencies.iter().all(|d| selected_ids.contains(d)) { continue; }
        let next = used.checked_add(s.tokens).ok_or(PlanError::ArithmeticOverflow)?;
        if next <= capacity { used = next; selected_ids.insert(s.id.clone()); }
    }
    let mut decisions = Vec::new();
    let mut rejected = Vec::new();
    for (request, s) in order {
        let selected = selected_ids.contains(&s.id);
        let reason = if selected { if s.mandatory { "mandatory" } else { "admitted" } } else if !s.dependencies.iter().all(|d| selected_ids.contains(d)) { "dependency_not_selected" } else { "budget_exhausted" }.to_string();
        let d = Decision { request_id: request.clone(), segment_id: s.id.clone(), tokens: s.tokens, priority: s.priority, selected, reason: reason.clone() };
        if !selected { rejected.push(Rejection { request_id: request, segment_id: s.id, reason }); }
        decisions.push(d);
    }
    let selected: Vec<_> = decisions.iter().filter(|d| d.selected).cloned().collect();
    let utilization = used.checked_mul(1000).ok_or(PlanError::ArithmeticOverflow)? / capacity.max(1);
    Ok(Plan { model: budget.model.clone(), budget: capacity, used_tokens: used, utilization_per_mille: utilization, selected, rejected, decisions })
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn packs_with_mandatory_and_dependency_receipts() {
        let requests = vec![Request { id:"r".into(), segments: vec![Segment{id:"m".into(),text:"".into(),tokens:2,priority:0,mandatory:true,dependencies:vec![]}, Segment{id:"a".into(),text:"".into(),tokens:3,priority:5,mandatory:false,dependencies:vec!["m".into()]}, Segment{id:"b".into(),text:"".into(),tokens:4,priority:1,mandatory:false,dependencies:vec![]}]}];
        let budget=ModelBudget{model:"x".into(),context_tokens:6,safety_margin:0};
        let a=plan(&requests,&budget,Algorithm::Greedy).unwrap(); let b=plan(&requests,&budget,Algorithm::Knapsack).unwrap();
        assert_eq!(a.used_tokens,6); assert_eq!(a.selected.len(),2); assert_eq!(b.selected.len(),2);
        assert_eq!(a,plan(&requests,&budget,Algorithm::Greedy).unwrap());
    }
}
