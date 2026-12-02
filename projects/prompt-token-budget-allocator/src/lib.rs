use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

pub trait TokenEstimator {
    fn count(&self, text: &str) -> Result<usize, String>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConservativeEstimator;

impl TokenEstimator for ConservativeEstimator {
    fn count(&self, text: &str) -> Result<usize, String> {
        if text.is_empty() { return Ok(0); }
        Ok(text.split_whitespace().count().max(text.chars().count().div_ceil(4)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind { System, History, Retrieved, Tool }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "format", rename_all = "snake_case")]
pub enum Content {
    Text { text: String },
    Passages { passages: Vec<String>, #[serde(default = "default_separator")] separator: String },
}

fn default_separator() -> String { "\n\n".into() }

impl Content {
    fn render(&self) -> String {
        match self { Self::Text { text } => text.clone(), Self::Passages { passages, separator } => passages.join(separator) }
    }
    fn truncate(&self, text: &str, estimator: &dyn TokenEstimator, limit: usize) -> Result<String, String> {
        match self {
            Self::Text { .. } => truncate_text(text, estimator, limit),
            Self::Passages { passages, separator } => {
                let mut result = String::new();
                for passage in passages {
                    let candidate = if result.is_empty() { passage.clone() } else { format!("{result}{separator}{passage}") };
                    if estimator.count(&candidate)? <= limit { result = candidate; continue; }
                    let remaining = limit.saturating_sub(estimator.count(&result)? + usize::from(!result.is_empty()) * estimator.count(separator)?);
                    if remaining > 0 {
                        let partial = truncate_text(passage, estimator, remaining)?;
                        if !partial.is_empty() { if !result.is_empty() { result.push_str(separator); } result.push_str(&partial); }
                    }
                    break;
                }
                Ok(result)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Section {
    pub id: String,
    pub kind: SectionKind,
    pub content: Content,
    #[serde(default)] pub priority: i32,
    #[serde(default)] pub required: bool,
    pub max_tokens: Option<usize>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy { PriorityFirst, Proportional }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request { pub budget: usize, #[serde(default = "default_policy")] pub policy: Policy, pub sections: Vec<Section> }
fn default_policy() -> Policy { Policy::PriorityFirst }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SectionReport {
    pub id: String, pub kind: SectionKind, pub estimated_tokens: usize,
    pub allocated_tokens: usize, pub included: String, pub omitted_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AllocationReport {
    pub budget: usize, pub used_tokens: usize, pub sections: Vec<SectionReport>, pub invariant_holds: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AllocationError { DuplicateId(String), RequiredOverflow { required: usize, budget: usize }, Estimator(String) }
impl fmt::Display for AllocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for AllocationError {}

pub fn allocate(request: &Request, estimator: &dyn TokenEstimator) -> Result<AllocationReport, AllocationError> {
    let mut ids = BTreeSet::new();
    let mut inputs = Vec::with_capacity(request.sections.len());
    for (index, section) in request.sections.iter().enumerate() {
        if !ids.insert(section.id.clone()) { return Err(AllocationError::DuplicateId(section.id.clone())); }
        let text = section.content.render();
        let estimate = estimator.count(&text).map_err(AllocationError::Estimator)?;
        inputs.push((index, estimate.min(section.max_tokens.unwrap_or(usize::MAX)), text));
    }
    let required = request.sections.iter().zip(&inputs).filter(|(s, _)| s.required).try_fold(0usize, |sum, (_, (_, n, _))| sum.checked_add(*n)).ok_or_else(|| AllocationError::Estimator("token total overflow".into()))?;
    if required > request.budget { return Err(AllocationError::RequiredOverflow { required, budget: request.budget }); }
    let mut allocations: Vec<usize> = inputs.iter().map(|(i, n, _)| if request.sections[*i].required { *n } else { 0 }).collect();
    let mut remaining = request.budget - required;
    let mut order: Vec<usize> = (0..inputs.len()).filter(|i| !request.sections[*i].required).collect();
    order.sort_by_key(|i| (std::cmp::Reverse(request.sections[*i].priority), *i));
    match request.policy {
        Policy::PriorityFirst => for i in order { let take = inputs[i].1.min(remaining); allocations[i] = take; remaining -= take; },
        Policy::Proportional => {
            let total: usize = order.iter().map(|i| inputs[*i].1).sum();
            let pool = remaining.min(total);
            if let Some(divisor) = total.checked_div(total).filter(|_| total > 0) {
                let mut assigned = 0;
                for i in &order { let share = pool.saturating_mul(inputs[*i].1) / divisor; allocations[*i] = share; assigned += share; }
                let mut leftovers = pool - assigned;
                for i in &order {
                    if leftovers == 0 { break; }
                    if allocations[*i] < inputs[*i].1 { allocations[*i] += 1; leftovers -= 1; }
                }
            }
        }
    }
    let mut reports = Vec::with_capacity(inputs.len());
    let mut used = 0usize;
    for (i, (index, estimate, text)) in inputs.iter().enumerate() {
        let section = &request.sections[*index];
        let allocation = allocations[i];
        let included = if allocation >= *estimate { text.clone() } else { section.content.truncate(text, estimator, allocation).map_err(AllocationError::Estimator)? };
        let actual = estimator.count(&included).map_err(AllocationError::Estimator)?;
        if actual > allocation { return Err(AllocationError::Estimator(format!("truncation exceeded allocation for {}", section.id))); }
        used = used.checked_add(actual).ok_or_else(|| AllocationError::Estimator("token total overflow".into()))?;
        let reason = if actual == *estimate { None } else if allocation == 0 { Some(if section.required { "required_empty_after_truncation" } else { "budget_exhausted" }.into()) } else { Some("truncated_to_allocation".into()) };
        reports.push(SectionReport { id: section.id.clone(), kind: section.kind.clone(), estimated_tokens: *estimate, allocated_tokens: allocation, included, omitted_reason: reason });
    }
    Ok(AllocationReport { budget: request.budget, used_tokens: used, sections: reports, invariant_holds: used <= request.budget })
}

fn truncate_text(text: &str, estimator: &dyn TokenEstimator, limit: usize) -> Result<String, String> {
    if estimator.count(text)? <= limit { return Ok(text.to_owned()); }
    let mut end = 0;
    for (idx, ch) in text.char_indices() { let next = idx + ch.len_utf8(); if estimator.count(&text[..next])? > limit { break; } end = next; }
    let prefix = &text[..end];
    let boundary = prefix.rfind(char::is_whitespace).map(|i| i + prefix[i..].chars().next().unwrap().len_utf8());
    Ok(prefix[..boundary.unwrap_or(end)].trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sec(id: &str, text: &str, required: bool, priority: i32) -> Section { Section { id: id.into(), kind: SectionKind::History, content: Content::Text { text: text.into() }, priority, required, max_tokens: None } }
    #[test] fn deterministic_and_within_budget() {
        let request = Request { budget: 5, policy: Policy::PriorityFirst, sections: vec![sec("sys", "alpha beta", true, 0), sec("h", "one two three", false, 1), sec("tool", "four five six", false, 1)] };
        let a = allocate(&request, &ConservativeEstimator).unwrap(); let b = allocate(&request, &ConservativeEstimator).unwrap();
        assert_eq!(a, b); assert!(a.invariant_holds); assert_eq!(a.used_tokens, 5);
    }
    #[test] fn reports_mandatory_overflow() {
        let request = Request { budget: 1, policy: Policy::PriorityFirst, sections: vec![sec("sys", "one two three", true, 0)] };
        assert!(matches!(allocate(&request, &ConservativeEstimator), Err(AllocationError::RequiredOverflow { .. })));
    }
}
