use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_MAX_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_EVENTS: usize = 20_000;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockMode { Shared, Exclusive, Update }

impl LockMode {
    fn conflicts(self, other: Self) -> bool {
        !matches!((self, other), (Self::Shared, Self::Shared))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Acquire { transaction: String, resource: String, mode: LockMode },
    Release { transaction: String, resource: String },
    Wait { transaction: String, resource: String, mode: LockMode },
    Unsupported { construct: String, #[serde(default)] detail: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace { pub events: Vec<Event> }

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WaitEdge { pub waiter: String, pub blocker: String, pub resource: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle { pub transactions: Vec<String>, pub resources: Vec<String> }

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Inversion {
    pub first_transaction: String,
    pub second_transaction: String,
    pub first_resource: String,
    pub second_resource: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic { pub kind: String, pub event_index: usize, pub message: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    pub wait_for: Vec<WaitEdge>,
    pub deadlocks: Vec<Cycle>,
    pub lock_order_inversions: Vec<Inversion>,
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Held { transaction: String, resource: String, mode: LockMode }

pub fn parse_trace(input: &str, max_bytes: usize, max_events: usize) -> Result<Trace, String> {
    if input.len() > max_bytes { return Err(format!("input exceeds {max_bytes} bytes")); }
    let mut events = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        if events.len() >= max_events { return Err(format!("trace exceeds {max_events} events")); }
        let event: Event = serde_json::from_str(line).map_err(|e| format!("line {}: invalid event JSON: {e}", line_no + 1))?;
        validate_event(&event).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        events.push(event);
    }
    Ok(Trace { events })
}

fn validate_id(value: &str, name: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
        return Err(format!("{name} must be non-empty, at most {MAX_ID_BYTES} bytes, and contain no control characters"));
    }
    Ok(())
}

fn validate_event(event: &Event) -> Result<(), String> {
    match event {
        Event::Acquire { transaction, resource, .. } | Event::Wait { transaction, resource, .. } => {
            validate_id(transaction, "transaction")?; validate_id(resource, "resource")?;
        }
        Event::Release { transaction, resource } => { validate_id(transaction, "transaction")?; validate_id(resource, "resource")?; }
        Event::Unsupported { construct, detail } => { validate_id(construct, "construct")?; if let Some(d) = detail { if d.len() > MAX_ID_BYTES { return Err("unsupported detail exceeds 256 bytes".into()); } } }
    }
    Ok(())
}

pub fn analyze(trace: &Trace) -> Analysis {
    let mut held = Vec::<Held>::new();
    let mut waits = BTreeSet::<WaitEdge>::new();
    let mut order = BTreeMap::<(String, String), BTreeSet<String>>::new();
    let mut diagnostics = Vec::new();
    for (event_index, event) in trace.events.iter().enumerate() {
        match event {
            Event::Acquire { transaction, resource, mode } => {
                let preceding = held.iter().filter(|h| h.transaction == *transaction).map(|h| h.resource.clone()).collect::<Vec<_>>();
                for before in preceding { if before != *resource { order.entry((before, resource.clone())).or_default().insert(transaction.clone()); } }
                if held.iter().any(|h| h.transaction == *transaction && h.resource == *resource) {
                    diagnostics.push(Diagnostic { kind: "duplicate_acquisition".into(), event_index, message: format!("transaction {transaction} acquires {resource} more than once; reentrancy is not modeled") });
                } else { held.push(Held { transaction: transaction.clone(), resource: resource.clone(), mode: *mode }); }
            }
            Event::Release { transaction, resource } => {
                if let Some(pos) = held.iter().position(|h| h.transaction == *transaction && h.resource == *resource) { held.remove(pos); }
                else { diagnostics.push(Diagnostic { kind: "unmatched_release".into(), event_index, message: format!("transaction {transaction} releases unheld resource {resource}") }); }
            }
            Event::Wait { transaction, resource, mode } => {
                let blockers = held.iter().filter(|h| h.transaction != *transaction && h.resource == *resource && mode.conflicts(h.mode)).map(|h| h.transaction.clone()).collect::<Vec<_>>();
                if blockers.is_empty() { diagnostics.push(Diagnostic { kind: "unblocked_wait".into(), event_index, message: format!("wait by {transaction} on {resource} has no conflicting prior holder") }); }
                for blocker in blockers { waits.insert(WaitEdge { waiter: transaction.clone(), blocker, resource: resource.clone() }); }
            }
            Event::Unsupported { construct, detail } => diagnostics.push(Diagnostic { kind: "unsupported_construct".into(), event_index, message: detail.as_ref().map_or_else(|| format!("unsupported trace construct: {construct}"), |d| format!("unsupported trace construct {construct}: {d}")) }),
        }
    }
    let wait_for = waits.into_iter().collect::<Vec<_>>();
    let deadlocks = cycles(&wait_for);
    let lock_order_inversions = find_inversions(&order);
    Analysis { wait_for, deadlocks, lock_order_inversions, diagnostics, coverage: "declared lock events only; SQL statements, isolation behavior, implicit locks, and engine-specific semantics are not inferred".into() }
}

fn cycles(edges: &[WaitEdge]) -> Vec<Cycle> {
    let mut graph = BTreeMap::<String, Vec<(String, String)>>::new();
    for edge in edges { graph.entry(edge.waiter.clone()).or_default().push((edge.blocker.clone(), edge.resource.clone())); }
    for next in graph.values_mut() { next.sort(); next.dedup(); }
    let mut found = BTreeSet::<Vec<String>>::new();
    for start in graph.keys() {
        let mut path = vec![start.clone()];
        cycle_dfs(start, start, &graph, &mut path, &mut found);
    }
    found.into_iter().map(|transactions| {
        let mut resources = Vec::new();
        for index in 0..transactions.len() {
            let from = &transactions[index]; let to = &transactions[(index + 1) % transactions.len()];
            if let Some(resource) = graph.get(from).and_then(|v| v.iter().filter(|(n, _)| n == to).map(|(_, r)| r).min()) { resources.push(resource.clone()); }
        }
        Cycle { transactions, resources }
    }).collect()
}

fn cycle_dfs(start: &str, current: &str, graph: &BTreeMap<String, Vec<(String, String)>>, path: &mut Vec<String>, found: &mut BTreeSet<Vec<String>>) {
    if let Some(nexts) = graph.get(current) {
        for (next, _) in nexts {
            if next == start && path.len() > 1 {
                let smallest = path.iter().min().unwrap();
                if path[0] == *smallest { found.insert(path.clone()); }
            } else if next.as_str() > start && !path.contains(next) {
                path.push(next.clone()); cycle_dfs(start, next, graph, path, found); path.pop();
            }
        }
    }
}

fn find_inversions(order: &BTreeMap<(String, String), BTreeSet<String>>) -> Vec<Inversion> {
    let mut result = BTreeSet::new();
    for ((a, b), first_txs) in order {
        if a >= b { continue; }
        if let Some(second_txs) = order.get(&(b.clone(), a.clone())) {
            for first in first_txs { for second in second_txs {
                result.insert(Inversion { first_transaction: first.clone(), second_transaction: second.clone(), first_resource: a.clone(), second_resource: b.clone() });
            }}
        }
    }
    result.into_iter().collect()
}
