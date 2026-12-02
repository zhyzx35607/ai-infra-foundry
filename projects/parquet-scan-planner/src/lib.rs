use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Scalar {
    Int(i64),
    Float(f64),
    String(String),
    Bool(bool),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ColumnStats {
    pub null_count: Option<u64>,
    pub row_count: Option<u64>,
    pub min: Option<Scalar>,
    pub max: Option<Scalar>,
    #[serde(default = "yes")]
    pub exact: bool,
}

fn yes() -> bool { true }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RowGroup {
    pub id: String,
    pub bytes: u64,
    #[serde(default)]
    pub columns: BTreeMap<String, ColumnStats>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Eq { column: String, value: Scalar },
    Lt { column: String, value: Scalar },
    Lte { column: String, value: Scalar },
    Gt { column: String, value: Scalar },
    Gte { column: String, value: Scalar },
    And { predicates: Vec<Predicate> },
    IsNull { column: String },
    IsNotNull { column: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupDecision {
    pub id: String,
    pub bytes: u64,
    pub action: String,
    pub reasons: Vec<String>,
    pub uncertain: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub row_groups: Vec<GroupDecision>,
    pub scanned_bytes: u64,
    pub skipped_bytes: u64,
    pub uncertain_groups: usize,
    pub uncertainty_bytes: u64,
}

fn compare(left: &Scalar, right: &Scalar) -> Option<Ordering> {
    match (left, right) {
        (Scalar::Int(a), Scalar::Int(b)) => Some(a.cmp(b)),
        (Scalar::Float(a), Scalar::Float(b)) if a.is_finite() && b.is_finite() => a.partial_cmp(b),
        (Scalar::String(a), Scalar::String(b)) => Some(a.cmp(b)),
        (Scalar::Bool(a), Scalar::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

fn disjoint(stats: &ColumnStats, pred: &Predicate) -> Option<&'static str> {
    if !stats.exact { return None; }
    let (value, op) = match pred {
        Predicate::Eq { value, .. } => (value, "eq"),
        Predicate::Lt { value, .. } => (value, "lt"),
        Predicate::Lte { value, .. } => (value, "lte"),
        Predicate::Gt { value, .. } => (value, "gt"),
        Predicate::Gte { value, .. } => (value, "gte"),
        _ => return None,
    };
    let min = stats.min.as_ref()?;
    let max = stats.max.as_ref()?;
    let low = compare(max, value)?;
    let high = compare(min, value)?;
    match op {
        "eq" if low == Ordering::Less || high == Ordering::Greater => Some("equality outside exact min/max"),
        "lt" if high != Ordering::Less => Some("minimum is at or above predicate bound"),
        "lte" if high == Ordering::Greater => Some("minimum is above predicate bound"),
        "gt" if low != Ordering::Greater => Some("maximum is at or below predicate bound"),
        "gte" if low == Ordering::Less => Some("maximum is below predicate bound"),
        _ => None,
    }
}

fn assess(group: &RowGroup, pred: &Predicate) -> (bool, bool, Vec<String>) {
    match pred {
        Predicate::And { predicates } => {
            let mut uncertain = false;
            let mut reasons = Vec::new();
            for child in predicates {
                let (impossible, child_uncertain, child_reasons) = assess(group, child);
                if impossible { return (true, false, child_reasons); }
                uncertain |= child_uncertain;
                reasons.extend(child_reasons);
            }
            (false, uncertain, if reasons.is_empty() { vec!["all conjuncts may match".into()] } else { reasons })
        }
        Predicate::IsNull { column } | Predicate::IsNotNull { column } => {
            let is_null = matches!(pred, Predicate::IsNull { .. });
            match group.columns.get(column) {
                Some(stats) if stats.exact => match stats.null_count {
                    Some(0) if is_null => (true, false, vec![format!("{column} has zero nulls")]),
                    Some(n) if stats.row_count.is_some_and(|rows| n >= rows) && !is_null => (true, false, vec![format!("{column} contains only nulls")]),
                    Some(_) => (false, false, vec![format!("null count permits predicate on {column}")]),
                    None => (false, true, vec![format!("{column} null count is missing")]),
                },
                Some(_) => (false, true, vec![format!("{column} null statistics are inexact")]),
                None => (false, true, vec![format!("statistics for {column} are missing")]),
            }
        }
        _ => {
            let column = match pred { Predicate::Eq {column,..}|Predicate::Lt{column,..}|Predicate::Lte{column,..}|Predicate::Gt{column,..}|Predicate::Gte{column,..} => column, _ => unreachable!() };
            match group.columns.get(column) {
                Some(stats) if stats.exact && stats.null_count.zip(stats.row_count).is_some_and(|(nulls, rows)| nulls >= rows) => (true, false, vec![format!("{column} contains only nulls, so the comparison cannot match")]),
                Some(stats) => match disjoint(stats, pred) {
                    Some(reason) => (true, false, vec![reason.into()]),
                    None => (false, true, vec![format!("{column} bounds are missing, inexact, overlapping, or type-incompatible")]),
                },
                None => (false, true, vec![format!("statistics for {column} are missing")]),
            }
        }
    }
}

pub fn plan(groups: &[RowGroup], predicate: &Predicate) -> Plan {
    let mut decisions = Vec::with_capacity(groups.len());
    let (mut scanned, mut skipped, mut uncertain_bytes, mut uncertain_groups) = (0u64, 0u64, 0u64, 0usize);
    for group in groups {
        let (prune, uncertain, reasons) = assess(group, predicate);
        if prune { skipped = skipped.saturating_add(group.bytes); } else { scanned = scanned.saturating_add(group.bytes); }
        if uncertain { uncertain_groups += 1; uncertain_bytes = uncertain_bytes.saturating_add(group.bytes); }
        decisions.push(GroupDecision { id: group.id.clone(), bytes: group.bytes, action: if prune {"prune"} else {"keep"}.into(), reasons, uncertain });
    }
    Plan { row_groups: decisions, scanned_bytes: scanned, skipped_bytes: skipped, uncertain_groups, uncertainty_bytes: uncertain_bytes }
}

#[derive(Clone, Debug, Serialize)]
pub struct SweepResult { pub seed: u64, pub groups: usize, pub predicates: usize, pub total_bytes: u64, pub scanned_bytes: u64, pub skipped_bytes: u64, pub pruning_ratio: f64 }

pub fn synthetic_sweep(seed: u64, groups_count: usize) -> SweepResult {
    let mut state = seed;
    let mut groups = Vec::with_capacity(groups_count);
    for index in 0..groups_count {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let start = ((state >> 32) % 10_000) as i64;
        let width = ((state >> 16) % 250) as i64;
        groups.push(RowGroup { id: format!("rg-{index:05}"), bytes: 64 * 1024 * 1024, columns: BTreeMap::from([("value".into(), ColumnStats { null_count: Some(0), row_count: Some(10_000), min: Some(Scalar::Int(start)), max: Some(Scalar::Int(start + width)), exact: true })]) });
    }
    let pred = Predicate::And { predicates: vec![Predicate::Gte { column: "value".into(), value: Scalar::Int(4500) }, Predicate::Lt { column: "value".into(), value: Scalar::Int(5500) }] };
    let result = plan(&groups, &pred);
    let total = result.scanned_bytes.saturating_add(result.skipped_bytes);
    SweepResult { seed, groups: groups_count, predicates: 1, total_bytes: total, scanned_bytes: result.scanned_bytes, skipped_bytes: result.skipped_bytes, pruning_ratio: if total == 0 { 0.0 } else { result.skipped_bytes as f64 / total as f64 } }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn group(id: &str, stats: Option<ColumnStats>) -> RowGroup {
        RowGroup { id: id.into(), bytes: 100, columns: stats.map(|s| BTreeMap::from([("x".into(), s)])).unwrap_or_default() }
    }
    fn exact(lo: i64, hi: i64, nulls: Option<u64>) -> ColumnStats { ColumnStats { null_count: nulls, row_count: Some(10), min: Some(Scalar::Int(lo)), max: Some(Scalar::Int(hi)), exact: true } }
    #[test]
    fn prunes_only_proven_disjoint_groups_and_accounts_bytes() {
        let input = vec![group("outside", Some(exact(0, 4, Some(0)))), group("overlap", Some(exact(4, 9, Some(0)))), group("missing", None), group("wrong_type", Some(ColumnStats { min: Some(Scalar::String("z".into())), max: Some(Scalar::String("zz".into())), ..exact(20, 30, Some(0)) })), group("inexact", Some(ColumnStats { exact: false, ..exact(0, 1, Some(0)) }))];
        let pred = Predicate::Eq { column: "x".into(), value: Scalar::Int(8) };
        let output = plan(&input, &pred);
        assert_eq!(output.skipped_bytes, 100);
        assert_eq!(output.scanned_bytes, 400);
        assert_eq!(output.uncertain_groups, 4);
        assert_eq!(output.row_groups[0].action, "prune");
        assert!(output.row_groups[3].uncertain);
    }
    #[test]
    fn null_checks_are_conservative_without_row_count() {
        let groups = vec![group("no-nulls", Some(exact(1, 2, Some(0)))), group("unknown", Some(ColumnStats { row_count: None, ..exact(1, 2, None) }))];
        let output = plan(&groups, &Predicate::IsNull { column: "x".into() });
        assert_eq!(output.row_groups[0].action, "prune");
        assert_eq!(output.row_groups[1].action, "keep");
    }
    #[test]
    fn sweep_is_deterministic() { assert_eq!(serde_json::to_string(&synthetic_sweep(42, 20)).unwrap(), serde_json::to_string(&synthetic_sweep(42, 20)).unwrap()); }
}
