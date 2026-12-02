use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_ROWS: usize = 10_000;
const MAX_DETAIL_BYTES: usize = 8_192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanNode {
    pub id: i64,
    pub parent: i64,
    pub detail: String,
    pub table: Option<String>,
    pub index: Option<String>,
    pub operations: Vec<Operation>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    TableScan,
    IndexSearch,
    CoveringIndex,
    TemporarySort,
    Materialization,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub nodes: Vec<PlanNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub kind: String,
    pub severity: String,
    pub before: String,
    pub after: String,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    pub before: Plan,
    pub after: Plan,
    pub findings: Vec<Finding>,
}

pub fn parse_plan(input: &str) -> Result<Plan, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 1048576 bytes".into());
    }
    let mut raw = Vec::<(i64, i64, String)>::new();
    if input.trim_start().starts_with('{') || input.trim_start().starts_with('[') {
        let value: serde_json::Value =
            serde_json::from_str(input).map_err(|e| format!("invalid plan JSON: {e}"))?;
        let rows = match &value {
            serde_json::Value::Array(rows) => rows,
            serde_json::Value::Object(object) => object
                .get("query_plan")
                .or_else(|| object.get("rows"))
                .and_then(serde_json::Value::as_array)
                .ok_or("JSON object must contain query_plan or rows array")?,
            _ => return Err("plan JSON must be an array or an object containing rows".into()),
        };
        if rows.len() > MAX_ROWS {
            return Err("plan exceeds 10000 rows".into());
        }
        for (position, row) in rows.iter().enumerate() {
            let (id, parent, detail) = if let Some(fields) = row.as_array() {
                if fields.len() != 4 {
                    return Err(format!("row {position} must have four SQLite EQP columns"));
                }
                (
                    fields[0]
                        .as_i64()
                        .ok_or_else(|| format!("row {position} has invalid id"))?,
                    fields[1]
                        .as_i64()
                        .ok_or_else(|| format!("row {position} has invalid parent"))?,
                    fields[3]
                        .as_str()
                        .ok_or_else(|| format!("row {position} has invalid detail"))?
                        .to_owned(),
                )
            } else if let Some(object) = row.as_object() {
                (
                    object
                        .get("id")
                        .and_then(serde_json::Value::as_i64)
                        .ok_or_else(|| format!("row {position} has invalid id"))?,
                    object
                        .get("parent")
                        .and_then(serde_json::Value::as_i64)
                        .ok_or_else(|| format!("row {position} has invalid parent"))?,
                    object
                        .get("detail")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| format!("row {position} has invalid detail"))?
                        .to_owned(),
                )
            } else {
                return Err(format!("row {position} must be an array or object"));
            };
            raw.push((id, parent, detail));
        }
    } else {
        for (position, line) in input.lines().enumerate() {
            let detail = line
                .trim()
                .trim_start_matches("|--")
                .trim_start_matches("`--")
                .trim_start_matches("--")
                .trim();
            if detail.is_empty() {
                continue;
            }
            let detail = if let Some((_, right)) = detail.split_once('|') {
                right.trim()
            } else {
                detail
            };
            if detail.is_empty() {
                continue;
            }
            raw.push((position as i64, 0, detail.to_owned()));
            if raw.len() > MAX_ROWS {
                return Err("plan exceeds 10000 rows".into());
            }
        }
    }
    let mut id_map = BTreeMap::new();
    for (position, (id, _, _)) in raw.iter().enumerate() {
        if id_map.insert(*id, position as i64 + 1).is_some() {
            return Err(format!("duplicate plan node id {id}"));
        }
    }
    let mut nodes = Vec::with_capacity(raw.len());
    for (id, parent, detail) in raw {
        if detail.len() > MAX_DETAIL_BYTES {
            return Err(format!("detail for node {id} exceeds 8192 bytes"));
        }
        let canonical = normalize_detail(&detail);
        let upper = canonical.to_ascii_uppercase();
        let mut operations = Vec::new();
        if upper.contains("SCAN ") && !upper.contains("SEARCH ") {
            operations.push(Operation::TableScan);
        }
        if upper.contains("SEARCH ") {
            operations.push(Operation::IndexSearch);
        }
        if upper.contains("USING COVERING INDEX") {
            operations.push(Operation::CoveringIndex);
        }
        if upper.contains("USE TEMP B-TREE") {
            operations.push(Operation::TemporarySort);
        }
        if upper.contains("MATERIALIZE ") || upper.contains("MATERIALIZE") {
            operations.push(Operation::Materialization);
        }
        let table =
            extract_after(&canonical, "SCAN ").or_else(|| extract_after(&canonical, "SEARCH "));
        let index = extract_after(&canonical, "USING COVERING INDEX ")
            .or_else(|| extract_after(&canonical, "USING INDEX "));
        let normalized_id = id_map[&id];
        let normalized_parent = id_map.get(&parent).copied().unwrap_or(0);
        nodes.push(PlanNode {
            id: normalized_id,
            parent: normalized_parent,
            detail: canonical,
            table,
            index,
            operations,
        });
    }
    nodes.sort_by_key(|n| (n.id, n.parent, n.detail.clone()));
    Ok(Plan { nodes })
}

fn normalize_detail(detail: &str) -> String {
    // Whitespace is formatting noise in captured EQP text. Preserve index and
    // predicate names because those are evidence used by the classifier.
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_after(detail: &str, marker: &str) -> Option<String> {
    let tail = detail.split_once(marker)?.1;
    let name = tail
        .split_whitespace()
        .next()?
        .trim_matches('"')
        .trim_matches('`')
        .trim_matches('[')
        .trim_matches(']')
        .trim_matches('(');
    (!name.is_empty()).then(|| name.to_owned())
}

pub fn compare(before: Plan, after: Plan) -> Audit {
    let mut findings = Vec::new();
    let before_scans = count(&before, Operation::TableScan);
    let after_scans = count(&after, Operation::TableScan);
    let before_searches = count(&before, Operation::IndexSearch);
    let after_searches = count(&after, Operation::IndexSearch);
    if after_scans > before_scans && before_searches > after_searches {
        findings.push(Finding {
            kind: "index_loss".into(),
            severity: "high".into(),
            before: format!("{before_searches} index searches, {before_scans} table scans"),
            after: format!("{after_searches} index searches, {after_scans} table scans"),
            evidence: changed_tables(&before, &after, Operation::TableScan),
        });
    } else if after_scans > before_scans {
        findings.push(Finding {
            kind: "additional_table_scan".into(),
            severity: "medium".into(),
            before: format!("{before_scans} table scans"),
            after: format!("{after_scans} table scans"),
            evidence: changed_tables(&before, &after, Operation::TableScan),
        });
    }
    if after_searches > before_searches {
        findings.push(Finding {
            kind: "index_search_added".into(),
            severity: "improvement".into(),
            before: format!("{before_searches} index searches"),
            after: format!("{after_searches} index searches"),
            evidence: changed_tables(&after, &before, Operation::IndexSearch),
        });
    }
    let before_temp = count(&before, Operation::TemporarySort);
    let after_temp = count(&after, Operation::TemporarySort);
    if after_temp > before_temp {
        findings.push(Finding {
            kind: "temporary_sort_added".into(),
            severity: "medium".into(),
            before: format!("{before_temp} temporary sorts"),
            after: format!("{after_temp} temporary sorts"),
            evidence: after
                .nodes
                .iter()
                .filter(|n| n.operations.contains(&Operation::TemporarySort))
                .map(|n| n.detail.clone())
                .collect::<Vec<_>>()
                .join("; "),
        });
    } else if before_temp > after_temp {
        findings.push(Finding {
            kind: "temporary_sort_removed".into(),
            severity: "improvement".into(),
            before: format!("{before_temp} temporary sorts"),
            after: format!("{after_temp} temporary sorts"),
            evidence: before
                .nodes
                .iter()
                .filter(|n| n.operations.contains(&Operation::TemporarySort))
                .map(|n| n.detail.clone())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }
    Audit {
        before,
        after,
        findings,
    }
}

fn count(plan: &Plan, operation: Operation) -> usize {
    plan.nodes
        .iter()
        .filter(|n| n.operations.contains(&operation))
        .count()
}

fn changed_tables(plan: &Plan, other: &Plan, operation: Operation) -> String {
    let mut counts = BTreeMap::<String, usize>::new();
    for node in plan
        .nodes
        .iter()
        .filter(|n| n.operations.contains(&operation))
    {
        *counts
            .entry(node.table.clone().unwrap_or_else(|| node.detail.clone()))
            .or_default() += 1;
    }
    let prior = other
        .nodes
        .iter()
        .filter(|n| n.operations.contains(&operation))
        .filter_map(|n| n.table.as_ref())
        .cloned()
        .collect::<Vec<_>>();
    let changed = counts
        .keys()
        .filter(|table| !prior.contains(table))
        .cloned()
        .collect::<Vec<_>>();
    if changed.is_empty() {
        counts.keys().cloned().collect::<Vec<_>>().join(", ")
    } else {
        changed.join(", ")
    }
}

pub fn compare_inputs(before: &str, after: &str) -> Result<Audit, String> {
    Ok(compare(parse_plan(before)?, parse_plan(after)?))
}
