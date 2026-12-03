use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_ROWS: usize = 10_000;
const MAX_DETAIL_BYTES: usize = 8_192;
const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanNode {
    /// Stable, one-based position in the captured plan. SQLite's own IDs are omitted.
    pub id: i64,
    /// Stable parent position, or zero for a root node.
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
    IndexScan,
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

#[derive(Debug)]
struct RawNode {
    id: i64,
    parent: i64,
    detail: String,
}

/// Parse four-column SQLite EQP JSON, row-object JSON, CLI tree text, or detail lines.
/// SQLite IDs and the unused EQP column are discarded during normalization.
pub fn parse_plan(input: &str) -> Result<Plan, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 1048576 bytes".into());
    }
    let trimmed = input.trim_start();
    let raw = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        parse_json_rows(input)?
    } else {
        parse_text_rows(input)?
    };
    normalize_rows(raw)
}

fn parse_json_rows(input: &str) -> Result<Vec<RawNode>, String> {
    let value: Value =
        serde_json::from_str(input).map_err(|error| format!("invalid plan JSON: {error}"))?;
    let rows = match &value {
        Value::Array(rows) => rows,
        Value::Object(object) => object
            .get("query_plan")
            .or_else(|| object.get("rows"))
            .and_then(Value::as_array)
            .ok_or("JSON object must contain query_plan or rows array")?,
        _ => return Err("plan JSON must be an array or an object containing rows".into()),
    };
    if rows.len() > MAX_ROWS {
        return Err("plan exceeds 10000 rows".into());
    }

    rows.iter()
        .enumerate()
        .map(|(position, row)| {
            let invalid = |field: &str| format!("row {position} has invalid {field}");
            let (id, parent, detail) = if let Some(fields) = row.as_array() {
                if fields.len() != 4 {
                    return Err(format!("row {position} must have four SQLite EQP columns"));
                }
                if fields[2].as_i64().is_none() {
                    return Err(invalid("unused column"));
                }
                (
                    fields[0].as_i64().ok_or_else(|| invalid("id"))?,
                    fields[1].as_i64().ok_or_else(|| invalid("parent"))?,
                    fields[3]
                        .as_str()
                        .ok_or_else(|| invalid("detail"))?
                        .to_owned(),
                )
            } else if let Some(object) = row.as_object() {
                (
                    object
                        .get("id")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| invalid("id"))?,
                    object
                        .get("parent")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| invalid("parent"))?,
                    object
                        .get("detail")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("detail"))?
                        .to_owned(),
                )
            } else {
                return Err(format!("row {position} must be an array or object"));
            };
            if detail.len() > MAX_DETAIL_BYTES {
                return Err(format!("detail for node {id} exceeds 8192 bytes"));
            }
            Ok(RawNode { id, parent, detail })
        })
        .collect()
}

fn parse_text_rows(input: &str) -> Result<Vec<RawNode>, String> {
    let mut raw = Vec::new();
    let mut tree_parents = Vec::<i64>::new();
    for (line_number, line) in input.lines().enumerate() {
        let line = line.trim_end();
        if line.trim().is_empty()
            || line.trim().eq_ignore_ascii_case("QUERY PLAN")
            || line.trim().eq_ignore_ascii_case("id|parent|notused|detail")
        {
            continue;
        }
        if line.chars().filter(|character| *character == '|').count() >= 3 {
            if let Some(row) = parse_pipe_row(line, line_number)? {
                push_raw(&mut raw, row)?;
                continue;
            }
            return Err(format!(
                "malformed pipe-delimited row on line {}",
                line_number + 1
            ));
        }
        let (depth, detail) = parse_tree_line(line);
        let detail = detail.trim();
        if detail.is_empty() || is_table_rule(detail) {
            continue;
        }
        if detail.len() > MAX_DETAIL_BYTES {
            return Err(format!(
                "detail on line {} exceeds 8192 bytes",
                line_number + 1
            ));
        }
        if depth > MAX_DEPTH {
            return Err(format!("tree depth exceeds {MAX_DEPTH}"));
        }
        if depth > tree_parents.len() {
            return Err(format!("invalid tree depth on line {}", line_number + 1));
        }
        tree_parents.truncate(depth);
        let id = i64::try_from(raw.len() + 1).map_err(|_| "too many plan rows")?;
        let parent = if depth == 0 {
            0
        } else {
            tree_parents[depth - 1]
        };
        push_raw(
            &mut raw,
            RawNode {
                id,
                parent,
                detail: detail.to_owned(),
            },
        )?;
        tree_parents.push(id);
    }
    Ok(raw)
}

fn push_raw(rows: &mut Vec<RawNode>, row: RawNode) -> Result<(), String> {
    if rows.len() == MAX_ROWS {
        return Err("plan exceeds 10000 rows".into());
    }
    rows.push(row);
    Ok(())
}

fn parse_pipe_row(line: &str, line_number: usize) -> Result<Option<RawNode>, String> {
    let Some((id, rest)) = line.split_once('|') else {
        return Ok(None);
    };
    let (parent, rest) = match rest.split_once('|') {
        Some(parts) => parts,
        None => return Ok(None),
    };
    let (unused, detail) = match rest.split_once('|') {
        Some(parts) => parts,
        None => return Ok(None),
    };
    let Ok(id) = id.trim().parse::<i64>() else {
        return Ok(None);
    };
    let parent = parent
        .trim()
        .parse::<i64>()
        .map_err(|_| format!("invalid parent on line {}", line_number + 1))?;
    if unused.trim().parse::<i64>().is_err() {
        return Err(format!("invalid unused column on line {}", line_number + 1));
    }
    let detail = detail.trim().to_owned();
    if detail.len() > MAX_DETAIL_BYTES {
        return Err(format!(
            "detail on line {} exceeds 8192 bytes",
            line_number + 1
        ));
    }
    Ok(Some(RawNode { id, parent, detail }))
}

fn parse_tree_line(line: &str) -> (usize, &str) {
    let mut position = 0;
    let mut depth = 0;
    while position < line.len() {
        let tail = &line[position..];
        let indentation = ["│   ", "│  ", "|  ", "   "]
            .iter()
            .find(|prefix| tail.starts_with(**prefix));
        if let Some(prefix) = indentation {
            depth += 1;
            position += prefix.len();
        } else {
            break;
        }
    }
    let tail = &line[position..];
    let detail = ["|--", "`--", "└──", "├──", "--"]
        .iter()
        .find_map(|prefix| tail.strip_prefix(prefix))
        .unwrap_or(tail);
    (depth, detail)
}

fn is_table_rule(line: &str) -> bool {
    line.len() > 2
        && line
            .chars()
            .all(|character| matches!(character, '-' | '+' | '|' | ' '))
}

fn normalize_rows(raw: Vec<RawNode>) -> Result<Plan, String> {
    if raw.len() > MAX_ROWS {
        return Err("plan exceeds 10000 rows".into());
    }
    let mut id_map = BTreeMap::new();
    for (position, row) in raw.iter().enumerate() {
        if id_map.insert(row.id, position as i64 + 1).is_some() {
            return Err(format!("duplicate plan node id {}", row.id));
        }
    }
    let mut nodes = Vec::with_capacity(raw.len());
    for (position, row) in raw.iter().enumerate() {
        if row.detail.len() > MAX_DETAIL_BYTES {
            return Err(format!("detail for node {} exceeds 8192 bytes", row.id));
        }
        let normalized_id = position as i64 + 1;
        let normalized_parent = match id_map.get(&row.parent) {
            Some(parent) => *parent,
            None if row.parent == 0 => 0,
            None => {
                return Err(format!(
                    "node {} refers to missing parent {}",
                    row.id, row.parent
                ))
            }
        };
        if normalized_parent == normalized_id {
            return Err(format!("node {} cannot be its own parent", row.id));
        }
        let detail = normalize_detail(&row.detail);
        if detail.is_empty() {
            return Err(format!("node {} has empty detail", row.id));
        }
        let upper = detail.to_ascii_uppercase();
        let mut operations = Vec::new();
        let is_scan = upper.starts_with("SCAN ");
        let is_search = upper.starts_with("SEARCH ");
        let uses_index = upper.contains(" USING INDEX ")
            || upper.contains(" USING COVERING INDEX ")
            || upper.contains(" USING AUTOMATIC INDEX ")
            || upper.contains(" USING AUTOMATIC COVERING INDEX ");
        if is_scan {
            operations.push(Operation::TableScan);
            if uses_index {
                operations.push(Operation::IndexScan);
            }
        }
        if is_search {
            operations.push(Operation::IndexSearch);
        }
        if upper.contains("USING COVERING INDEX") {
            operations.push(Operation::CoveringIndex);
        }
        if upper.contains("USE TEMP B-TREE") {
            operations.push(Operation::TemporarySort);
        }
        if upper == "MATERIALIZE" || upper.starts_with("MATERIALIZE ") {
            operations.push(Operation::Materialization);
        }
        let table = if is_scan {
            identifier_after(&detail, "SCAN ")
        } else if is_search {
            identifier_after(&detail, "SEARCH ")
        } else {
            None
        };
        let index = extract_index(&detail);
        nodes.push(PlanNode {
            id: normalized_id,
            parent: normalized_parent,
            detail,
            table,
            index,
            operations,
        });
    }
    validate_tree(&nodes)?;
    Ok(Plan { nodes })
}

fn validate_tree(nodes: &[PlanNode]) -> Result<(), String> {
    for node in nodes {
        let mut parent = node.parent;
        let mut depth = 0;
        while parent != 0 {
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(format!("tree depth exceeds {MAX_DEPTH}"));
            }
            let ancestor = nodes
                .get((parent - 1) as usize)
                .ok_or_else(|| format!("node {} refers to missing parent {parent}", node.id))?;
            if ancestor.id == node.id {
                return Err(format!("cycle at node {}", node.id));
            }
            parent = ancestor.parent;
        }
    }
    Ok(())
}

fn normalize_detail(detail: &str) -> String {
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn identifier_after(detail: &str, marker: &str) -> Option<String> {
    let (_, tail) = split_once_ascii_case_insensitive(detail, marker)?;
    let tail = tail.trim_start();
    let (identifier, _) = take_identifier(tail)?;
    (!identifier.is_empty()).then_some(identifier)
}

fn take_identifier(input: &str) -> Option<(String, usize)> {
    let first = input.chars().next()?;
    let closing = match first {
        '"' => Some('"'),
        '`' => Some('`'),
        '[' => Some(']'),
        _ => None,
    };
    if let Some(closing) = closing {
        let mut value = String::new();
        let mut chars = input.char_indices().skip(1).peekable();
        while let Some((position, character)) = chars.next() {
            if character == closing {
                if chars.peek().is_some_and(|(_, next)| *next == closing) {
                    value.push(closing);
                    chars.next();
                    continue;
                }
                return Some((value, position + character.len_utf8()));
            }
            value.push(character);
        }
        return None;
    }
    let end = input
        .char_indices()
        .find(|(_, character)| character.is_whitespace() || *character == '(')
        .map_or(input.len(), |(position, _)| position);
    Some((input[..end].to_owned(), end))
}

fn extract_index(detail: &str) -> Option<String> {
    for marker in [
        " USING AUTOMATIC COVERING INDEX ",
        " USING COVERING INDEX ",
        " USING AUTOMATIC INDEX ",
        " USING INDEX ",
    ] {
        if let Some(index) = identifier_after(detail, marker) {
            return Some(index);
        }
    }
    None
}

fn split_once_ascii_case_insensitive<'a>(
    input: &'a str,
    marker: &str,
) -> Option<(&'a str, &'a str)> {
    let position = input
        .as_bytes()
        .windows(marker.len())
        .position(|window| window.eq_ignore_ascii_case(marker.as_bytes()))?;
    let end = position + marker.len();
    Some((&input[..position], &input[end..]))
}

#[derive(Default)]
struct AccessCounts {
    scans: Vec<&'static str>,
    searches: Vec<bool>,
}

fn access_counts(plan: &Plan) -> BTreeMap<String, AccessCounts> {
    let mut counts = BTreeMap::<String, AccessCounts>::new();
    for node in &plan.nodes {
        let Some(table) = node.table.as_ref() else {
            continue;
        };
        let entry = counts.entry(table.clone()).or_default();
        if node.operations.contains(&Operation::TableScan) {
            entry
                .scans
                .push(if node.operations.contains(&Operation::IndexScan) {
                    "indexed scan"
                } else {
                    "table scan"
                });
        }
        if node.operations.contains(&Operation::IndexSearch) {
            entry
                .searches
                .push(node.operations.contains(&Operation::CoveringIndex));
        }
    }
    counts
}

pub fn compare(before: Plan, after: Plan) -> Audit {
    let mut findings = Vec::new();
    let before_access = access_counts(&before);
    let after_access = access_counts(&after);
    let tables = before_access
        .keys()
        .chain(after_access.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut paired_scan_losses = 0;
    let mut extra_scans = Vec::new();
    let mut extra_scan_count = 0;
    let mut loss_evidence = Vec::new();
    let mut covering_loss = Vec::new();
    let mut added_search_evidence = Vec::new();
    let mut added_search_count = 0;

    for table in &tables {
        let prior = before_access.get(table);
        let current = after_access.get(table);
        let prior_searches = prior.map_or(0, |counts| counts.searches.len());
        let current_searches = current.map_or(0, |counts| counts.searches.len());
        let prior_scans = prior.map_or(0, |counts| counts.scans.len());
        let current_scans = current.map_or(0, |counts| counts.scans.len());
        let lost_searches = prior_searches.saturating_sub(current_searches);
        let added_searches = current_searches.saturating_sub(prior_searches);
        let added_scans = current_scans.saturating_sub(prior_scans);
        let paired = lost_searches.min(added_scans);
        if paired > 0 {
            paired_scan_losses += paired;
            loss_evidence.push(format!(
                "{table}: {} → {}",
                access_details(&before, table, true),
                access_details(&after, table, false)
            ));
        }
        if added_searches > 0 {
            added_search_count += added_searches;
            added_search_evidence.push(format!("{table}: {}", access_details(&after, table, true)));
        }
        if added_scans > paired {
            extra_scan_count += added_scans - paired;
            extra_scans.push(format!("{table}: {}", access_details(&after, table, false)));
        }
        let lost_covering = prior.map_or(0, |counts| {
            counts.searches.iter().filter(|covering| **covering).count()
        });
        let current_covering = current.map_or(0, |counts| {
            counts.searches.iter().filter(|covering| **covering).count()
        });
        if lost_covering > current_covering && current_searches > 0 {
            covering_loss.push(format!(
                "{table}: {} → {}",
                access_details(&before, table, true),
                access_details(&after, table, true)
            ));
        }
    }
    if paired_scan_losses > 0 {
        findings.push(Finding {
            kind: "index_loss".into(),
            severity: "high".into(),
            before: format!("{paired_scan_losses} indexed accesses"),
            after: format!("{paired_scan_losses} corresponding table scans"),
            evidence: loss_evidence.join("; "),
        });
    }
    if !extra_scans.is_empty() {
        findings.push(Finding {
            kind: "additional_table_scan".into(),
            severity: "medium".into(),
            before: "no scan for the affected source".into(),
            after: format!("{extra_scan_count} additional table scans"),
            evidence: extra_scans.join("; "),
        });
    }
    if !covering_loss.is_empty() {
        findings.push(Finding {
            kind: "covering_index_lost".into(),
            severity: "medium".into(),
            before: "covering index search".into(),
            after: "non-covering index search".into(),
            evidence: covering_loss.join("; "),
        });
    }

    let before_searches = count(&before, Operation::IndexSearch);
    let after_searches = count(&after, Operation::IndexSearch);
    if !added_search_evidence.is_empty() {
        findings.push(Finding {
            kind: "index_search_added".into(),
            severity: "improvement".into(),
            before: format!("{before_searches} index searches overall"),
            after: format!("{added_search_count} additional table-specific index searches"),
            evidence: added_search_evidence.join("; "),
        });
    } else if before_searches > after_searches && paired_scan_losses == 0 {
        findings.push(Finding {
            kind: "index_search_removed".into(),
            severity: "medium".into(),
            before: format!("{before_searches} index searches"),
            after: format!("{after_searches} index searches"),
            evidence: removed_access_details(&before, &after, Operation::IndexSearch),
        });
    }

    add_count_finding(
        &mut findings,
        &before,
        &after,
        Operation::TemporarySort,
        CountFindingConfig {
            added_kind: "temporary_sort_added",
            removed_kind: "temporary_sort_removed",
            label: "temporary sorts",
            added_severity: "medium",
        },
    );
    add_count_finding(
        &mut findings,
        &before,
        &after,
        Operation::Materialization,
        CountFindingConfig {
            added_kind: "materialization_added",
            removed_kind: "materialization_removed",
            label: "materializations",
            added_severity: "informational",
        },
    );

    Audit {
        before,
        after,
        findings,
    }
}

fn access_details(plan: &Plan, table: &str, searches_only: bool) -> String {
    plan.nodes
        .iter()
        .filter(|node| node.table.as_deref() == Some(table))
        .filter(|node| !searches_only || node.operations.contains(&Operation::IndexSearch))
        .map(|node| node.detail.as_str())
        .collect::<Vec<_>>()
        .join(" + ")
}

fn added_access_details(plan: &Plan, other: &Plan, operation: Operation) -> String {
    let prior = other
        .nodes
        .iter()
        .filter(|node| node.operations.contains(&operation))
        .filter_map(|node| node.table.as_deref())
        .collect::<BTreeSet<_>>();
    let details = plan
        .nodes
        .iter()
        .filter(|node| node.operations.contains(&operation))
        .filter(|node| {
            node.table
                .as_ref()
                .is_none_or(|table| !prior.contains(table.as_str()))
        })
        .map(|node| node.detail.clone())
        .collect::<Vec<_>>();
    if details.is_empty() {
        plan.nodes
            .iter()
            .filter(|node| node.operations.contains(&operation))
            .map(|node| node.detail.clone())
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        details.join("; ")
    }
}

fn removed_access_details(plan: &Plan, other: &Plan, operation: Operation) -> String {
    added_access_details(plan, other, operation)
}

struct CountFindingConfig {
    added_kind: &'static str,
    removed_kind: &'static str,
    label: &'static str,
    added_severity: &'static str,
}

fn add_count_finding(
    findings: &mut Vec<Finding>,
    before: &Plan,
    after: &Plan,
    operation: Operation,
    config: CountFindingConfig,
) {
    let prior = count(before, operation.clone());
    let current = count(after, operation.clone());
    if prior == current {
        return;
    }
    let added = current > prior;
    let evidence_plan = if added { after } else { before };
    let evidence = evidence_plan
        .nodes
        .iter()
        .filter(|node| node.operations.contains(&operation))
        .map(|node| node.detail.clone())
        .collect::<Vec<_>>()
        .join("; ");
    findings.push(Finding {
        kind: if added {
            config.added_kind
        } else {
            config.removed_kind
        }
        .into(),
        severity: if added {
            config.added_severity
        } else {
            "improvement"
        }
        .into(),
        before: format!("{prior} {}", config.label),
        after: format!("{current} {}", config.label),
        evidence,
    });
}

fn count(plan: &Plan, operation: Operation) -> usize {
    plan.nodes
        .iter()
        .filter(|node| node.operations.contains(&operation))
        .count()
}

pub fn compare_inputs(before: &str, after: &str) -> Result<Audit, String> {
    Ok(compare(parse_plan(before)?, parse_plan(after)?))
}
