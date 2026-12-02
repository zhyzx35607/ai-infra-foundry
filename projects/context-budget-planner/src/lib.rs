use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextItem {
    pub id: String,
    pub estimated_tokens: usize,
    pub priority: f64,
    pub source: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub mandatory: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Utility {
    #[default]
    Priority,
    PriorityPower { exponent: f64 },
}

impl Utility {
    fn value(&self, priority: f64) -> f64 {
        match self { Self::Priority => priority, Self::PriorityPower { exponent } => priority.powf(*exponent) }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub status: String,
    pub reason: Option<String>,
    pub tokens: usize,
    pub utility: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub budget: usize,
    pub tokens_used: usize,
    pub utility: f64,
    pub feasible: bool,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannerError { DuplicateId(String), InvalidPriority(String), InvalidUtility, TooManyItems(usize), UnknownDependency { item: String, dependency: String }, DependencyCycle(Vec<String>) }

impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for PlannerError {}

fn visit(id: &str, items: &BTreeMap<String, &ContextItem>, marks: &mut BTreeMap<String, u8>, order: &mut Vec<String>) -> Result<(), PlannerError> {
    match marks.get(id).copied().unwrap_or(0) { 1 => return Err(PlannerError::DependencyCycle(vec![id.to_owned()])), 2 => return Ok(()), _ => {} }
    marks.insert(id.to_owned(), 1);
    let item = items[id];
    for dep in &item.depends_on {
        if !items.contains_key(dep) { return Err(PlannerError::UnknownDependency { item: id.to_owned(), dependency: dep.clone() }); }
        visit(dep, items, marks, order)?;
    }
    marks.insert(id.to_owned(), 2);
    order.push(id.to_owned());
    Ok(())
}

pub fn plan(items: &[ContextItem], budget: usize, utility: &Utility) -> Result<Plan, PlannerError> {
    if let Utility::PriorityPower { exponent } = utility { if !exponent.is_finite() || *exponent <= 0.0 { return Err(PlannerError::InvalidUtility); } }
    let mut by_id = BTreeMap::new();
    for item in items {
        if !item.priority.is_finite() || item.priority < 0.0 { return Err(PlannerError::InvalidPriority(item.id.clone())); }
        if by_id.insert(item.id.clone(), item).is_some() { return Err(PlannerError::DuplicateId(item.id.clone())); }
    }
    let mut order = Vec::new();
    let mut marks = BTreeMap::new();
    for id in by_id.keys() { visit(id, &by_id, &mut marks, &mut order)?; }
    let n = order.len();
    if n > 24 { return Err(PlannerError::TooManyItems(n)); }
    let index: BTreeMap<_, _> = order.iter().enumerate().map(|(i, id)| (id.clone(), i)).collect();
    let mandatory: BTreeSet<usize> = order.iter().enumerate().filter_map(|(i,id)| by_id[id].mandatory.then_some(i)).collect();
    let mandatory_closure = closure(&mandatory, &order, &by_id, &index);
    let mandatory_tokens: usize = mandatory_closure.iter().map(|&i| by_id[&order[i]].estimated_tokens).sum();
    let feasible = mandatory_tokens <= budget;
    let mut selected = BTreeSet::new();
    let mut best_score = (f64::NEG_INFINITY, usize::MAX, Vec::new());
    if feasible {
        let free: Vec<usize> = (0..n).filter(|i| !mandatory_closure.contains(i)).collect();
        for mask in 0u64..(1u64 << free.len()) {
            let mut candidate = mandatory_closure.clone();
            for (bit, &i) in free.iter().enumerate() { if mask & (1u64 << bit) != 0 { candidate.insert(i); } }
            if candidate.iter().any(|&i| by_id[&order[i]].depends_on.iter().any(|d| !candidate.contains(&index[d]))) { continue; }
            let cost: usize = candidate.iter().map(|&i| by_id[&order[i]].estimated_tokens).sum();
            if cost > budget { continue; }
            let value: f64 = candidate.iter().map(|&i| utility.value(by_id[&order[i]].priority)).sum();
            let ordered: Vec<usize> = candidate.iter().copied().collect();
            let current = (value, cost, ordered);
            if better(&current, Some(&best_score)) { best_score = current; selected = candidate; }
        }
    }
    let tokens_used = selected.iter().map(|&i| by_id[&order[i]].estimated_tokens).sum();
    let total_utility = selected.iter().map(|&i| utility.value(by_id[&order[i]].priority)).sum();
    let entries = order.iter().enumerate().map(|(i,id)| {
        let item = by_id[id];
        let (status, reason) = if selected.contains(&i) { ("selected", None) }
            else if !feasible { ("excluded", Some(format!("plan infeasible: mandatory dependency closure costs {mandatory_tokens} tokens, exceeding budget {budget}"))) }
            else if item.depends_on.iter().any(|d| !selected.contains(&index[d])) { ("dependency_blocked", Some("one or more dependencies were not selected".into())) }
            else if mandatory_closure.contains(&i) { ("excluded", Some("mandatory dependency closure does not fit the budget".into())) }
            else { ("excluded", Some("no remaining budget or lower utility than selected alternatives".into())) };
        Entry { id: id.clone(), status: status.into(), reason, tokens: item.estimated_tokens, utility: utility.value(item.priority) }
    }).collect();
    Ok(Plan { budget, tokens_used, utility: total_utility, feasible, entries })
}

fn closure(seed: &BTreeSet<usize>, order: &[String], items: &BTreeMap<String, &ContextItem>, index: &BTreeMap<String, usize>) -> BTreeSet<usize> {
    let mut result = seed.clone();
    let mut stack: Vec<_> = seed.iter().copied().collect();
    while let Some(i) = stack.pop() { for dep in &items[&order[i]].depends_on { let j = index[dep]; if result.insert(j) { stack.push(j); } } }
    result
}

fn better(candidate: &(f64, usize, Vec<usize>), current: Option<&(f64, usize, Vec<usize>)>) -> bool {
    match current { None => true, Some(old) => candidate.0.total_cmp(&old.0).is_gt() || (candidate.0.total_cmp(&old.0).is_eq() && (candidate.1 < old.1 || (candidate.1 == old.1 && candidate.2 < old.2))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: &str, tokens: usize, priority: f64, deps: &[&str], mandatory: bool) -> ContextItem { ContextItem { id:id.into(), estimated_tokens:tokens, priority, source:"fixture".into(), depends_on:deps.iter().map(|s|s.to_string()).collect(), mandatory } }
    #[test]
    fn respects_dependencies_and_reports_blocking() {
        let p=plan(&[item("base",3,1.0,&[],false),item("detail",4,9.0,&["base"],false),item("standalone",4,5.0,&[],false)],5,&Utility::default()).unwrap();
        assert_eq!(p.tokens_used,4); assert_eq!(p.entries.iter().find(|e|e.id=="detail").unwrap().status,"dependency_blocked");
    }
    #[test]
    fn mandatory_infeasibility_is_explicit() {
        let p=plan(&[item("must",6,1.0,&[],true),item("other",1,9.0,&[],false)],5,&Utility::default()).unwrap();
        assert!(!p.feasible); assert_eq!(p.tokens_used,0); assert!(p.entries[0].reason.as_ref().unwrap().contains("exceeding budget"));
    }
    #[test]
    fn ties_are_stable_by_id_and_repeated_run() {
        let input=[item("z",2,1.0,&[],false),item("a",2,1.0,&[],false)];
        let first=serde_json::to_string(&plan(&input,2,&Utility::default()).unwrap()).unwrap();
        assert_eq!(first,serde_json::to_string(&plan(&input,2,&Utility::default()).unwrap()).unwrap());
        assert!(first.contains("\"id\":\"a\",\"status\":\"selected\""));
    }
}
