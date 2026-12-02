use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_PASSAGES: usize = 10_000;
pub const MAX_SUBTOPICS: usize = 512;
pub const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Passage {
    pub id: String,
    pub text: String,
    pub relevance: f64,
    pub token_cost: u32,
    pub coverage: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub subtopics: Vec<String>,
    pub passages: Vec<Passage>,
    pub token_budget: u64,
    #[serde(default = "default_penalty")]
    pub redundancy_penalty: f64,
}
fn default_penalty() -> f64 { 0.25 }

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub passage_id: String,
    pub selected: bool,
    pub marginal_gain: f64,
    pub coverage: BTreeMap<String, f64>,
    pub exclusion_reason: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ResultSet {
    pub selected_ids: Vec<String>,
    pub tokens_used: u64,
    pub coverage: BTreeMap<String, f64>,
    pub decisions: Vec<Decision>,
}

#[derive(Debug)]
pub enum SelectorError { Invalid(String) }
impl std::fmt::Display for SelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { match self { Self::Invalid(s) => f.write_str(s) } }
}
impl std::error::Error for SelectorError {}

impl Request {
    pub fn validate(&self) -> Result<(), SelectorError> {
        let bad = |s: &str| Err(SelectorError::Invalid(s.to_string()));
        if self.passages.len() > MAX_PASSAGES { return bad("passage limit exceeded"); }
        if self.subtopics.is_empty() || self.subtopics.len() > MAX_SUBTOPICS { return bad("subtopic count out of bounds"); }
        if !self.redundancy_penalty.is_finite() || !(0.0..=1.0).contains(&self.redundancy_penalty) { return bad("redundancy_penalty must be finite and between 0 and 1"); }
        let topics: BTreeSet<_> = self.subtopics.iter().collect();
        if topics.len() != self.subtopics.len() || self.subtopics.iter().any(|s| s.is_empty() || s.len() > 256) { return bad("subtopics must be unique, non-empty, and at most 256 bytes"); }
        let mut ids = BTreeSet::new();
        for p in &self.passages {
            if p.id.is_empty() || p.id.len() > 256 || !ids.insert(&p.id) { return bad("passage ids must be unique, non-empty, and at most 256 bytes"); }
            if p.text.len() > MAX_TEXT_BYTES { return bad("passage text limit exceeded"); }
            if !p.relevance.is_finite() || !(0.0..=1.0).contains(&p.relevance) { return bad("relevance must be finite and between 0 and 1"); }
            if p.token_cost == 0 { return bad("token_cost must be positive"); }
            if p.coverage.keys().any(|k| !topics.contains(k)) || p.coverage.values().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)) { return bad("coverage keys must name subtopics and values must be between 0 and 1"); }
        }
        Ok(())
    }
}

fn objective(coverage: &BTreeMap<String, f64>, topics: &[String], penalty: f64) -> f64 {
    let covered: f64 = topics.iter().map(|t| coverage.get(t).copied().unwrap_or(0.0)).sum();
    let redundancy: f64 = topics.iter().map(|t| coverage.get(t).copied().unwrap_or(0.0).powi(2)).sum();
    covered - penalty * redundancy / 2.0
}

pub fn select(request: &Request) -> Result<ResultSet, SelectorError> {
    request.validate()?;
    let mut coverage = BTreeMap::new();
    let mut used = 0u64;
    let mut chosen = BTreeSet::new();
    let mut decisions = Vec::with_capacity(request.passages.len());
    loop {
        let current = objective(&coverage, &request.subtopics, request.redundancy_penalty);
        let mut best: Option<(usize, f64, BTreeMap<String, f64>)> = None;
        for (i, p) in request.passages.iter().enumerate() {
            if chosen.contains(&i) || used + u64::from(p.token_cost) > request.token_budget { continue; }
            let mut next = coverage.clone();
            for (topic, strength) in &p.coverage {
                let old = next.get(topic).copied().unwrap_or(0.0);
                next.insert(topic.clone(), 1.0 - (1.0 - old) * (1.0 - strength));
            }
            let gain = (objective(&next, &request.subtopics, request.redundancy_penalty) - current).max(0.0) * p.relevance;
            let score = gain / f64::from(p.token_cost);
            if best.as_ref().is_none_or(|(j, best_score, _)| score > *best_score || (score == *best_score && p.id < request.passages[*j].id)) { best = Some((i, score, next)); }
        }
        let Some((index, score, next)) = best else { break; };
        if score <= f64::EPSILON { break; }
        let p = &request.passages[index];
        chosen.insert(index);
        used += u64::from(p.token_cost);
        coverage = next;
        decisions.push(Decision { passage_id: p.id.clone(), selected: true, marginal_gain: score, coverage: coverage.clone(), exclusion_reason: None });
    }
    for (i, p) in request.passages.iter().enumerate() {
        if chosen.contains(&i) { continue; }
        let reason = if u64::from(p.token_cost) > request.token_budget { "over_budget" } else if used + u64::from(p.token_cost) > request.token_budget { "remaining_budget" } else { "zero_marginal_gain" };
        let mut next = coverage.clone();
        for (topic, strength) in &p.coverage { let old = next.get(topic).copied().unwrap_or(0.0); next.insert(topic.clone(), 1.0 - (1.0 - old) * (1.0 - strength)); }
        let gain = (objective(&next, &request.subtopics, request.redundancy_penalty) - objective(&coverage, &request.subtopics, request.redundancy_penalty)).max(0.0) * p.relevance;
        decisions.push(Decision { passage_id: p.id.clone(), selected: false, marginal_gain: gain, coverage: coverage.clone(), exclusion_reason: Some(reason.to_string()) });
    }
    let mut selected_ids: Vec<_> = decisions.iter().filter(|d| d.selected).map(|d| d.passage_id.clone()).collect();
    // Decisions report selection order; preserve it in selected_ids for attribution.
    selected_ids.shrink_to_fit();
    Ok(ResultSet { selected_ids, tokens_used: used, coverage, decisions })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Request {
        Request { subtopics: vec!["a".into(), "b".into()], token_budget: 4, redundancy_penalty: 0.2, passages: vec![
            Passage { id: "a1".into(), text: "A".into(), relevance: 1.0, token_cost: 2, coverage: BTreeMap::from([("a".into(), 1.0)]) },
            Passage { id: "b1".into(), text: "B".into(), relevance: 1.0, token_cost: 2, coverage: BTreeMap::from([("b".into(), 1.0)]) },
            Passage { id: "a2".into(), text: "A duplicate".into(), relevance: 1.0, token_cost: 2, coverage: BTreeMap::from([("a".into(), 1.0)]) },
        ] }
    }
    #[test]
    fn covers_distinct_topics_within_budget_and_accounts_for_every_passage() {
        let result = select(&fixture()).unwrap();
        assert_eq!(result.selected_ids, vec!["a1", "b1"]);
        assert_eq!(result.tokens_used, 4);
        assert_eq!(result.coverage["a"], 1.0);
        assert!(result.decisions.iter().any(|d| d.passage_id == "a2" && !d.selected));
    }
    #[test]
    fn rejects_invalid_ranges() {
        let mut request = fixture(); request.passages[0].relevance = 2.0;
        assert!(request.validate().is_err());
    }
}
