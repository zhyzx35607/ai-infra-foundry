use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ROW_GROUPS: usize = 100_000;
pub const MAX_COLUMNS_PER_GROUP: usize = 4096;
pub const MAX_COLUMN_NAME_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}

#[derive(Clone, Debug, Deserialize)]
pub struct Snapshot {
    pub row_groups: Vec<RowGroup>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RowGroup {
    pub rows: u64,
    pub total_bytes: u64,
    pub columns: Vec<ColumnStats>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ColumnStats {
    pub column: String,
    #[serde(default)]
    pub min: Option<Scalar>,
    #[serde(default)]
    pub max: Option<Scalar>,
    #[serde(default)]
    pub null_count: Option<u64>,
    #[serde(default = "yes")]
    pub reliable: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Compare {
        column: String,
        cmp: Compare,
        value: Scalar,
    },
    IsNull {
        column: String,
        negated: bool,
    },
    And {
        terms: Vec<Predicate>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, Serialize)]
pub struct Evidence {
    pub predicate: String,
    pub decision: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupReport {
    pub index: usize,
    pub selected: bool,
    pub total_bytes: u64,
    pub estimated_bytes_avoided: u64,
    pub evidence: Vec<Evidence>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub selected_groups: Vec<usize>,
    pub estimated_bytes_avoided: u64,
    pub row_groups: Vec<GroupReport>,
}

fn compare(a: &Scalar, b: &Scalar) -> Option<Ordering> {
    match (a, b) {
        (Scalar::Number(a), Scalar::Number(b)) if a.is_finite() && b.is_finite() => {
            a.partial_cmp(b)
        }
        (Scalar::Text(a), Scalar::Text(b)) => Some(a.cmp(b)),
        (Scalar::Bool(a), Scalar::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

fn eval(
    predicate: &Predicate,
    columns: &[ColumnStats],
    rows: u64,
    evidence: &mut Vec<Evidence>,
) -> bool {
    match predicate {
        Predicate::And { terms } => {
            let mut impossible = false;
            for term in terms {
                impossible |= eval(term, columns, rows, evidence);
            }
            impossible
        }
        Predicate::Compare { column, cmp, value } => {
            let label = format!("{} {:?} {:?}", column, cmp, value);
            let Some(stats) = columns.iter().find(|s| s.column == *column) else {
                evidence.push(Evidence {
                    predicate: label,
                    decision: "unknown".into(),
                    reason: "column statistics missing".into(),
                });
                return false;
            };
            if !stats.reliable {
                evidence.push(Evidence {
                    predicate: label,
                    decision: "unknown".into(),
                    reason: "statistics marked unreliable".into(),
                });
                return false;
            }
            if stats
                .min
                .as_ref()
                .zip(stats.max.as_ref())
                .is_some_and(|(lo, hi)| compare(lo, hi) == Some(Ordering::Greater))
            {
                evidence.push(Evidence {
                    predicate: label,
                    decision: "unknown".into(),
                    reason: "contradictory min/max bounds".into(),
                });
                return false;
            }
            let low = stats.min.as_ref().and_then(|x| compare(x, value));
            let high = stats.max.as_ref().and_then(|x| compare(x, value));
            let bounds_exclude = match cmp {
                Compare::Eq => low == Some(Ordering::Greater) || high == Some(Ordering::Less),
                Compare::Ne => low == Some(Ordering::Equal) && high == Some(Ordering::Equal),
                Compare::Lt => low.is_some_and(|o| o != Ordering::Less),
                Compare::Le => low == Some(Ordering::Greater),
                Compare::Gt => high.is_some_and(|o| o != Ordering::Greater),
                Compare::Ge => high == Some(Ordering::Less),
            };
            let all_null = stats.null_count == Some(rows) && rows > 0;
            let contradictory_empty = stats.null_count == Some(0)
                && stats.min.is_none()
                && stats.max.is_none()
                && rows > 0;
            let excluded = if contradictory_empty {
                false
            } else {
                bounds_exclude || all_null
            };
            let reason = if contradictory_empty {
                "zero null count with absent bounds is contradictory"
            } else if all_null {
                "all rows are null, so comparison cannot match"
            } else if excluded {
                "min/max bounds exclude all matching values"
            } else {
                "bounds overlap or required statistics are missing"
            };
            evidence.push(Evidence {
                predicate: label,
                decision: if excluded { "pruned" } else { "selected" }.into(),
                reason: reason.into(),
            });
            excluded
        }
        Predicate::IsNull { column, negated } => {
            let label = format!("{} IS {}NULL", column, if *negated { "NOT " } else { "" });
            let Some(stats) = columns.iter().find(|s| s.column == *column) else {
                evidence.push(Evidence {
                    predicate: label,
                    decision: "unknown".into(),
                    reason: "column statistics missing".into(),
                });
                return false;
            };
            if !stats.reliable {
                evidence.push(Evidence {
                    predicate: label,
                    decision: "unknown".into(),
                    reason: "statistics marked unreliable".into(),
                });
                return false;
            }
            let result = match stats.null_count {
                Some(0) if !*negated => Some(false),
                Some(0) => Some(true),
                Some(n) if n == rows && !*negated => Some(true),
                Some(n) if n < rows && *negated => Some(true),
                Some(n) if n == rows && *negated => Some(false),
                _ => None,
            };
            let pruned = result == Some(false);
            evidence.push(Evidence {
                predicate: label,
                decision: if pruned {
                    "pruned"
                } else if result == Some(true) {
                    "selected"
                } else {
                    "unknown"
                }
                .into(),
                reason: match result {
                    Some(false) => "null count proves no matching values",
                    Some(true) => "null count proves matching values exist",
                    None => "null count missing",
                }
                .into(),
            });
            pruned
        }
    }
}

pub fn analyze(snapshot: Snapshot, predicate: &Predicate) -> Result<Report, String> {
    if snapshot.row_groups.len() > MAX_ROW_GROUPS {
        return Err("row-group limit exceeded".into());
    }
    let mut selected_groups = Vec::new();
    let mut total_avoided = 0u64;
    let mut reports = Vec::with_capacity(snapshot.row_groups.len());
    for (index, group) in snapshot.row_groups.iter().enumerate() {
        if group.columns.len() > MAX_COLUMNS_PER_GROUP {
            return Err(format!("column limit exceeded in row group {index}"));
        }
        let mut seen = std::collections::HashSet::new();
        for column in &group.columns {
            if column.column.is_empty() || column.column.len() > MAX_COLUMN_NAME_BYTES {
                return Err(format!("invalid column name in row group {index}"));
            }
            if !seen.insert(&column.column) {
                return Err(format!("duplicate column statistics for {}", column.column));
            }
            if column.null_count.is_some_and(|n| n > group.rows) {
                return Err(format!("null count exceeds row count in row group {index}"));
            }
            if column
                .min
                .as_ref()
                .is_some_and(|v| matches!(v, Scalar::Number(n) if !n.is_finite()))
                || column
                    .max
                    .as_ref()
                    .is_some_and(|v| matches!(v, Scalar::Number(n) if !n.is_finite()))
            {
                return Err(format!("non-finite statistic in row group {index}"));
            }
        }
        let mut evidence = Vec::new();
        let pruned = eval(predicate, &group.columns, group.rows, &mut evidence);
        let avoided = if pruned { group.total_bytes } else { 0 };
        total_avoided = total_avoided
            .checked_add(avoided)
            .ok_or("avoided-byte total overflow")?;
        if !pruned {
            selected_groups.push(index);
        }
        reports.push(GroupReport {
            index,
            selected: !pruned,
            total_bytes: group.total_bytes,
            estimated_bytes_avoided: avoided,
            evidence,
        });
    }
    Ok(Report {
        selected_groups,
        estimated_bytes_avoided: total_avoided,
        row_groups: reports,
    })
}

pub fn parse_snapshot(input: &[u8]) -> Result<Snapshot, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 4 MiB limit".into());
    }
    serde_json::from_slice(input).map_err(|e| format!("invalid metadata snapshot: {e}"))
}
