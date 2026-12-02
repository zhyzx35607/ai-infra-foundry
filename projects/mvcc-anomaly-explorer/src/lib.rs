use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_MAX_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_SCHEDULES: usize = 10_000;
pub const MAX_TRANSACTIONS: usize = 12;
pub const MAX_OPERATIONS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub transactions: Vec<Transaction>,
    /// Transaction identifiers in commit order. Every transaction must appear exactly once.
    pub commit_order: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    /// Snapshot is the maximum 1-based commit sequence visible when this transaction starts. Zero means the initial database state.
    pub snapshot: usize,
    #[serde(default)]
    pub operations: Vec<Operation>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Read { key: String },
    Write { key: String },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub classification: String,
    pub witness: Vec<String>,
    pub cycle: Vec<String>,
    pub explanation: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    pub findings: Vec<Finding>,
    pub aborted_transactions: Vec<String>,
    pub conflict_edges: Vec<ConflictEdge>,
    pub bounds: Bounds,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConflictEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub key: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds { pub schedules_examined: usize, pub schedules_limit: usize, pub max_transactions: usize, pub max_operations: usize }

/// Parses bounded JSON Lines input into validated schedules.
///
/// # Errors
/// Returns an error for oversized input, malformed JSON, or an invalid schedule.
pub fn parse_jsonl(input: &str, max_bytes: usize, max_schedules: usize) -> Result<Vec<Schedule>, String> {
    if input.len() > max_bytes { return Err(format!("input exceeds {max_bytes} bytes")); }
    let mut schedules = Vec::new();
    for (line, text) in input.lines().enumerate() {
        if text.trim().is_empty() { continue; }
        if schedules.len() >= max_schedules { return Err(format!("input exceeds {max_schedules} schedules")); }
        let schedule = serde_json::from_str(text).map_err(|e| format!("line {}: invalid schedule JSON: {e}", line + 1))?;
        validate(&schedule).map_err(|e| format!("line {}: {e}", line + 1))?;
        schedules.push(schedule);
    }
    Ok(schedules)
}

/// Checks schedule limits, identifiers, snapshots, and commit ordering.
///
/// # Errors
/// Returns an error when any schedule invariant is violated.
pub fn validate(schedule: &Schedule) -> Result<(), String> {
    if schedule.transactions.is_empty() || schedule.transactions.len() > MAX_TRANSACTIONS { return Err(format!("schedule must contain 1..={MAX_TRANSACTIONS} transactions")); }
    let mut ids = BTreeSet::new();
    let mut writes = 0;
    for tx in &schedule.transactions {
        if tx.id.is_empty() || !ids.insert(tx.id.clone()) { return Err("transaction identifiers must be non-empty and unique".into()); }
        if tx.operations.len() > MAX_OPERATIONS { return Err(format!("transaction {} exceeds {MAX_OPERATIONS} operations", tx.id)); }
        for op in &tx.operations {
            let key = match op { Operation::Read { key } | Operation::Write { key } => key };
            if key.is_empty() { return Err("keys must be non-empty".into()); }
            if matches!(op, Operation::Write { .. }) { writes += 1; }
        }
    }
    if writes > MAX_OPERATIONS { return Err(format!("schedule exceeds {MAX_OPERATIONS} writes")); }
    let order: BTreeSet<_> = schedule.commit_order.iter().cloned().collect();
    if order.len() != schedule.transactions.len() || order != ids || schedule.commit_order.len() != ids.len() { return Err("commit_order must contain every transaction exactly once".into()); }
    let position: BTreeMap<_, _> = schedule.commit_order.iter().enumerate().map(|(i, id)| (id, i)).collect();
    for tx in &schedule.transactions { if tx.snapshot > position.get(&tx.id).copied().unwrap_or(usize::MAX) + 1 { return Err(format!("transaction {} snapshot exceeds its commit position", tx.id)); } }
    Ok(())
}

/// Builds the committed version history and conflict graph for one schedule.
///
/// # Errors
/// Returns an error if the schedule is invalid.
pub fn analyze(schedule: &Schedule) -> Result<Analysis, String> {
    validate(schedule)?;
    let position: BTreeMap<_, _> = schedule.commit_order.iter().enumerate().map(|(i, id)| (id.as_str(), i + 1)).collect();
    let transactions: BTreeMap<_, _> = schedule.transactions.iter().map(|tx| (tx.id.as_str(), tx)).collect();
    let mut versions: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
    let mut aborted = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut reads: Vec<(&str, &str, usize)> = Vec::new();
    for txid in &schedule.commit_order {
        let tx = transactions[txid.as_str()];
        if tx.operations.iter().filter_map(|op| if let Operation::Write { key } = op { Some(key.as_str()) } else { None }).any(|key| versions.get(key).into_iter().flatten().any(|(_, commit)| *commit > tx.snapshot)) { aborted.insert(tx.id.as_str()); continue; }
        for op in &tx.operations {
            match op {
                Operation::Read { key } => {
                    let visible = versions.get(key.as_str()).and_then(|vs| vs.iter().filter(|(_, commit)| *commit <= tx.snapshot).max_by_key(|(_, commit)| *commit));
                    if let Some((writer, _)) = visible { if *writer != tx.id { edges.insert(ConflictEdge { from: (*writer).into(), to: tx.id.clone(), kind: "read_write".into(), key: key.clone() }); } }
                    reads.push((&tx.id, key, tx.snapshot));
                }
                Operation::Write { key } => {
                    if let Some(prior) = versions.get(key.as_str()).into_iter().flatten().filter(|prior| prior.0 != tx.id && prior.1 > tx.snapshot).min_by_key(|prior| prior.1) {
                        edges.insert(ConflictEdge { from: prior.0.into(), to: tx.id.clone(), kind: "write_write".into(), key: key.clone() });
                    }
                    versions.entry(key).or_default().push((&tx.id, position[tx.id.as_str()]));
                }
            }
        }
    }
    for (reader, key, snapshot) in reads {
        if let Some(later_writer) = versions.get(key).into_iter().flatten().find(|(writer, commit)| *writer != reader && *commit > snapshot) {
            edges.insert(ConflictEdge { from: reader.into(), to: later_writer.0.into(), kind: "anti_dependency".into(), key: key.into() });
        }
    }
    let mut findings = Vec::new();
    if !aborted.is_empty() {
        findings.push(Finding { classification: "first_committer_wins_abort".into(), witness: aborted.iter().map(|id| (*id).to_string()).collect(), cycle: Vec::new(), explanation: "a transaction attempted to write a key changed after its snapshot and must abort under snapshot isolation".into() });
    } else if let Some(cycle) = find_cycle(&edges) {
        let classification = if has_write_skew(schedule) { "write_skew" } else { "serialization_cycle" };
        findings.push(Finding { classification: classification.into(), witness: cycle.clone(), cycle: cycle.clone(), explanation: cycle.iter().enumerate().map(|(i, from)| format!("{} -> {}", from, cycle[(i + 1) % cycle.len()])).collect::<Vec<_>>().join("; ") });
    }
    if findings.is_empty() && has_write_skew(schedule) {
        findings.push(Finding { classification: "write_skew".into(), witness: schedule.commit_order.clone(), cycle: Vec::new(), explanation: "concurrent transactions read a shared snapshot and commit disjoint writes after both predicates were satisfied".into() });
    }
    if findings.is_empty() { findings.push(Finding { classification: "serializable".into(), witness: schedule.commit_order.clone(), cycle: Vec::new(), explanation: "the conflict graph is acyclic".into() }); }
    Ok(Analysis { findings, aborted_transactions: aborted.into_iter().map(str::to_string).collect(), conflict_edges: edges.into_iter().collect(), bounds: Bounds { schedules_examined: 1, schedules_limit: 1, max_transactions: MAX_TRANSACTIONS, max_operations: MAX_OPERATIONS } })
}

fn has_write_skew(schedule: &Schedule) -> bool {
    for (i, a) in schedule.transactions.iter().enumerate() { for b in schedule.transactions.iter().skip(i + 1) {
        if a.snapshot != b.snapshot || a.snapshot < schedule.commit_order.len().saturating_sub(2) { continue; }
        let reads_a: BTreeSet<_> = a.operations.iter().filter_map(|op| if let Operation::Read { key } = op { Some(key.as_str()) } else { None }).collect();
        let reads_b: BTreeSet<_> = b.operations.iter().filter_map(|op| if let Operation::Read { key } = op { Some(key.as_str()) } else { None }).collect();
        let writes_a: BTreeSet<_> = a.operations.iter().filter_map(|op| if let Operation::Write { key } = op { Some(key.as_str()) } else { None }).collect();
        let writes_b: BTreeSet<_> = b.operations.iter().filter_map(|op| if let Operation::Write { key } = op { Some(key.as_str()) } else { None }).collect();
        if !writes_a.is_empty() && !writes_b.is_empty() && writes_a.is_disjoint(&writes_b) && !reads_a.is_disjoint(&writes_b) && !reads_b.is_disjoint(&writes_a) { return true; }
    }}
    false
}
fn find_cycle(edges: &BTreeSet<ConflictEdge>) -> Option<Vec<String>> {
    let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges { graph.entry(&edge.from).or_default().push(&edge.to); }
    for next in graph.values_mut() { next.sort_unstable(); next.dedup(); }
    for start in graph.keys() {
        let mut path = vec![(*start).to_string()];
        if dfs_cycle(start, start, &graph, &mut path) { return Some(path); }
    }
    None
}
fn dfs_cycle<'a>(start: &'a str, current: &'a str, graph: &BTreeMap<&'a str, Vec<&'a str>>, path: &mut Vec<String>) -> bool {
    if let Some(nexts) = graph.get(current) { for next in nexts {
        if *next == start && path.len() > 1 { return true; }
        if *next > start && !path.iter().any(|node| node == next) { path.push((*next).into()); if dfs_cycle(start, next, graph, path) { return true; } path.pop(); }
    }}
    false
}
