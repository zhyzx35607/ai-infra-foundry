use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Scalar {
    I64(i64),
    U64(u64),
    F64(f64),
    Bool(bool),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Predicate {
    Eq { column: String, value: Scalar },
    Ne { column: String, value: Scalar },
    Lt { column: String, value: Scalar },
    Le { column: String, value: Scalar },
    Gt { column: String, value: Scalar },
    Ge { column: String, value: Scalar },
    And { predicates: Vec<Predicate> },
    Or { predicates: Vec<Predicate> },
    IsNull { column: String },
    IsNotNull { column: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ColumnType {
    I64,
    U64,
    F64,
    Bool,
    String,
    Unsupported { name: String },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnStats {
    pub column: String,
    pub data_type: ColumnType,
    #[serde(default)]
    pub min: Option<Scalar>,
    #[serde(default)]
    pub max: Option<Scalar>,
    #[serde(default)]
    pub null_count: Option<u64>,
    pub row_count: u64,
    #[serde(default)]
    pub min_truncated: bool,
    #[serde(default)]
    pub max_truncated: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowGroup {
    pub id: String,
    pub columns: Vec<ColumnStats>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub predicate: Predicate,
    pub row_groups: Vec<RowGroup>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupResult {
    pub id: String,
    pub decision: String,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub retained: usize,
    pub pruned: usize,
    pub row_groups: Vec<GroupResult>,
    pub diagnostics: Vec<String>,
}

fn compatible(t: &ColumnType, v: &Scalar) -> bool {
    matches!(
        (t, v),
        (ColumnType::I64, Scalar::I64(_))
            | (ColumnType::U64, Scalar::U64(_))
            | (ColumnType::F64, Scalar::F64(_))
            | (ColumnType::Bool, Scalar::Bool(_))
            | (ColumnType::String, Scalar::String(_))
    )
}
fn cmp(a: &Scalar, b: &Scalar) -> Option<Ordering> {
    match (a, b) {
        (Scalar::I64(a), Scalar::I64(b)) => Some(a.cmp(b)),
        (Scalar::U64(a), Scalar::U64(b)) => Some(a.cmp(b)),
        (Scalar::F64(a), Scalar::F64(b)) if a.is_finite() && b.is_finite() => a.partial_cmp(b),
        (Scalar::Bool(a), Scalar::Bool(b)) => Some(a.cmp(b)),
        (Scalar::String(a), Scalar::String(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        _ => None,
    }
}

/// Returns true only when valid statistics prove that no row can match.
fn impossible(p: &Predicate, rg: &RowGroup, diagnostics: &mut Vec<String>) -> bool {
    match p {
        Predicate::And { predicates } => predicates.iter().any(|p| impossible(p, rg, diagnostics)),
        Predicate::Or { predicates } => {
            !predicates.is_empty() && predicates.iter().all(|p| impossible(p, rg, diagnostics))
        }
        _ => {
            let col = match p {
                Predicate::Eq { column, .. }
                | Predicate::Ne { column, .. }
                | Predicate::Lt { column, .. }
                | Predicate::Le { column, .. }
                | Predicate::Gt { column, .. }
                | Predicate::Ge { column, .. }
                | Predicate::IsNull { column }
                | Predicate::IsNotNull { column } => column,
                _ => unreachable!(),
            };
            let Some(s) = rg.columns.iter().find(|s| s.column == *col) else {
                diagnostics.push(format!("{}: missing statistics for {col}", rg.id));
                return false;
            };
            if s.row_count == 0 {
                diagnostics.push(format!("{}.{col}: zero row count is malformed", rg.id));
                return false;
            }
            if let Some(n) = s.null_count {
                if n > s.row_count {
                    diagnostics.push(format!("{}.{col}: null_count exceeds row_count", rg.id));
                    return false;
                }
            }
            if let ColumnType::Unsupported { name } = &s.data_type {
                diagnostics.push(format!("{}.{col}: unsupported type {name}", rg.id));
                return false;
            }
            match p {
                Predicate::IsNull { .. } => s.null_count == Some(0),
                Predicate::IsNotNull { .. } => s.null_count == Some(s.row_count),
                _ => {
                    let value = match p {
                        Predicate::Eq { value, .. }
                        | Predicate::Ne { value, .. }
                        | Predicate::Lt { value, .. }
                        | Predicate::Le { value, .. }
                        | Predicate::Gt { value, .. }
                        | Predicate::Ge { value, .. } => value,
                        _ => unreachable!(),
                    };
                    if !compatible(&s.data_type, value) {
                        diagnostics.push(format!(
                            "{}.{col}: predicate/statistics type mismatch",
                            rg.id
                        ));
                        return false;
                    }
                    if s.null_count == Some(s.row_count) {
                        return true;
                    }
                    let (Some(min), Some(max)) = (&s.min, &s.max) else {
                        diagnostics.push(format!("{}.{col}: absent bounds", rg.id));
                        return false;
                    };
                    if s.min_truncated || s.max_truncated {
                        diagnostics.push(format!("{}.{col}: truncated bounds", rg.id));
                        return false;
                    }
                    let (Some(order), Some(valid)) = (
                        cmp(min, max),
                        Some(compatible(&s.data_type, min) && compatible(&s.data_type, max)),
                    ) else {
                        diagnostics.push(format!("{}.{col}: malformed bounds", rg.id));
                        return false;
                    };
                    if order == Ordering::Greater || !valid {
                        diagnostics.push(format!("{}.{col}: malformed bounds", rg.id));
                        return false;
                    }
                    let (Some(lo), Some(hi)) = (cmp(value, min), cmp(value, max)) else {
                        diagnostics.push(format!("{}.{col}: incomparable bounds", rg.id));
                        return false;
                    };
                    let has_values = s.null_count != Some(s.row_count);
                    if !has_values {
                        return true;
                    }
                    match p {
                        Predicate::Eq { .. } => lo == Ordering::Less || hi == Ordering::Greater,
                        Predicate::Ne { .. } => lo == Ordering::Equal && hi == Ordering::Equal,
                        Predicate::Lt { .. } => lo != Ordering::Greater,
                        Predicate::Le { .. } => lo == Ordering::Less,
                        Predicate::Gt { .. } => hi != Ordering::Less,
                        Predicate::Ge { .. } => hi == Ordering::Greater,
                        _ => false,
                    }
                }
            }
        }
    }
}

pub fn evaluate(input: Input) -> Report {
    let mut diagnostics = Vec::new();
    let mut row_groups = Vec::new();
    for rg in &input.row_groups {
        let before = diagnostics.len();
        let pruned = impossible(&input.predicate, rg, &mut diagnostics);
        let reason = if pruned {
            "statistics prove predicate impossible".into()
        } else if diagnostics.len() > before {
            diagnostics[before..].join("; ")
        } else {
            "statistics overlap predicate".into()
        };
        row_groups.push(GroupResult {
            id: rg.id.clone(),
            decision: if pruned { "pruned" } else { "retained" }.into(),
            reason,
        });
    }
    let pruned = row_groups.iter().filter(|g| g.decision == "pruned").count();
    Report {
        retained: row_groups.len() - pruned,
        pruned,
        row_groups,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_proven_disjoint_groups_are_pruned() {
        let input: Input=serde_json::from_str(r#"{"predicate":{"op":"gt","column":"x","value":{"type":"i64","value":5}},"row_groups":[{"id":"low","columns":[{"column":"x","data_type":{"type":"i64"},"min":{"type":"i64","value":1},"max":{"type":"i64","value":4},"null_count":0,"row_count":10}]},{"id":"missing","columns":[{"column":"x","data_type":{"type":"i64"},"row_count":10}]},{"id":"truncated","columns":[{"column":"x","data_type":{"type":"i64"},"min":{"type":"i64","value":1},"max":{"type":"i64","value":4},"null_count":0,"row_count":10,"max_truncated":true}]}]}"#).unwrap();
        let report = evaluate(input);
        assert_eq!(report.pruned, 1);
        assert_eq!(report.retained, 2);
        assert!(report
            .row_groups
            .iter()
            .filter(|g| g.id != "low")
            .all(|g| g.decision == "retained"));
    }
}
