use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const DEFAULT_MAX_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_EVENTS: usize = 20_000;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    Shared,
    Exclusive,
    Update,
}

impl LockMode {
    fn conflicts(self, other: Self) -> bool {
        !matches!((self, other), (Self::Shared, Self::Shared))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Acquire {
        transaction: String,
        resource: String,
        mode: LockMode,
    },
    Release {
        transaction: String,
        resource: String,
    },
    Wait {
        transaction: String,
        resource: String,
        mode: LockMode,
    },
    Unsupported {
        construct: String,
        #[serde(default)]
        detail: Option<String>,
    },
    /// Created by `parse_trace` for an event whose `type` is not in the schema.
    UnsupportedEventType { event_type: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WaitEdge {
    pub waiter: String,
    pub blocker: String,
    pub resource: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub transactions: Vec<String>,
    pub resources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Inversion {
    pub first_transaction: String,
    pub second_transaction: String,
    pub first_resource: String,
    pub second_resource: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub kind: String,
    pub event_index: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    pub wait_for: Vec<WaitEdge>,
    pub deadlocks: Vec<Cycle>,
    pub lock_order_inversions: Vec<Inversion>,
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Held {
    transaction: String,
    resource: String,
    mode: LockMode,
}

pub fn parse_trace(input: &str, max_bytes: usize, max_events: usize) -> Result<Trace, String> {
    if input.len() > max_bytes {
        return Err(format!("input exceeds {max_bytes} bytes"));
    }

    let mut events = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if events.len() >= max_events {
            return Err(format!("trace exceeds {max_events} events"));
        }

        let value: Value = serde_json::from_str(line)
            .map_err(|error| format!("line {}: invalid event JSON: {error}", line_no + 1))?;
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("line {}: event must have a string type", line_no + 1))?
            .to_owned();

        let event = match event_type.as_str() {
            "acquire" | "release" | "wait" | "unsupported" => serde_json::from_value(value)
                .map_err(|error| {
                    format!("line {}: invalid {event_type} event: {error}", line_no + 1)
                })?,
            _ => Event::UnsupportedEventType { event_type },
        };
        validate_event(&event).map_err(|error| format!("line {}: {error}", line_no + 1))?;
        events.push(event);
    }
    Ok(Trace { events })
}

fn validate_id(value: &str, name: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
        return Err(format!(
            "{name} must be non-empty, at most {MAX_ID_BYTES} bytes, and contain no control characters"
        ));
    }
    Ok(())
}

fn validate_event(event: &Event) -> Result<(), String> {
    match event {
        Event::Acquire {
            transaction,
            resource,
            ..
        }
        | Event::Wait {
            transaction,
            resource,
            ..
        }
        | Event::Release {
            transaction,
            resource,
        } => {
            validate_id(transaction, "transaction")?;
            validate_id(resource, "resource")?;
        }
        Event::Unsupported { construct, detail } => {
            validate_id(construct, "construct")?;
            if let Some(detail) = detail {
                if detail.len() > MAX_ID_BYTES {
                    return Err(format!("unsupported detail exceeds {MAX_ID_BYTES} bytes"));
                }
            }
        }
        Event::UnsupportedEventType { event_type } => validate_id(event_type, "event type")?,
    }
    Ok(())
}

pub fn analyze(trace: &Trace) -> Analysis {
    let mut held = Vec::<Held>::new();
    let mut pending_waits = BTreeMap::<(String, String), LockMode>::new();
    let mut order = BTreeMap::<(String, String), BTreeSet<String>>::new();
    let mut diagnostics = Vec::new();

    for (event_index, event) in trace.events.iter().enumerate() {
        match event {
            Event::Acquire {
                transaction,
                resource,
                mode,
            } => {
                if held
                    .iter()
                    .any(|lock| lock.transaction == *transaction && lock.resource == *resource)
                {
                    diagnostics.push(Diagnostic {
                        kind: "duplicate_acquisition".into(),
                        event_index,
                        message: format!(
                            "transaction {transaction} acquires {resource} more than once; reentrancy is not modeled"
                        ),
                    });
                    continue;
                }

                for lock in held.iter().filter(|lock| lock.transaction == *transaction) {
                    if lock.resource != *resource {
                        order
                            .entry((lock.resource.clone(), resource.clone()))
                            .or_default()
                            .insert(transaction.clone());
                    }
                }
                pending_waits.remove(&(transaction.clone(), resource.clone()));
                held.push(Held {
                    transaction: transaction.clone(),
                    resource: resource.clone(),
                    mode: *mode,
                });
            }
            Event::Release {
                transaction,
                resource,
            } => {
                if let Some(position) = held
                    .iter()
                    .position(|lock| lock.transaction == *transaction && lock.resource == *resource)
                {
                    held.remove(position);
                } else {
                    diagnostics.push(Diagnostic {
                        kind: "unmatched_release".into(),
                        event_index,
                        message: format!(
                            "transaction {transaction} releases unheld resource {resource}"
                        ),
                    });
                }
            }
            Event::Wait {
                transaction,
                resource,
                mode,
            } => {
                pending_waits.remove(&(transaction.clone(), resource.clone()));
                let blockers = held
                    .iter()
                    .filter(|lock| {
                        lock.transaction != *transaction
                            && lock.resource == *resource
                            && mode.conflicts(lock.mode)
                    })
                    .map(|lock| lock.transaction.clone())
                    .collect::<BTreeSet<_>>();

                if blockers.is_empty() {
                    diagnostics.push(Diagnostic {
                        kind: "unblocked_wait".into(),
                        event_index,
                        message: format!(
                            "wait by {transaction} on {resource} has no conflicting prior holder"
                        ),
                    });
                } else {
                    pending_waits.insert((transaction.clone(), resource.clone()), *mode);
                }
            }
            Event::Unsupported { construct, detail } => diagnostics.push(Diagnostic {
                kind: "unsupported_construct".into(),
                event_index,
                message: detail.as_ref().map_or_else(
                    || format!("unsupported trace construct: {construct}"),
                    |detail| format!("unsupported trace construct {construct}: {detail}"),
                ),
            }),
            Event::UnsupportedEventType { event_type } => diagnostics.push(Diagnostic {
                kind: "unsupported_event_type".into(),
                event_index,
                message: format!("unsupported trace event type: {event_type}"),
            }),
        }
    }

    let mut waits = BTreeSet::<WaitEdge>::new();
    for ((waiter, resource), mode) in pending_waits {
        for lock in held.iter().filter(|lock| {
            lock.transaction != waiter && lock.resource == resource && mode.conflicts(lock.mode)
        }) {
            waits.insert(WaitEdge {
                waiter: waiter.clone(),
                blocker: lock.transaction.clone(),
                resource: resource.clone(),
            });
        }
    }
    let wait_for = waits.into_iter().collect::<Vec<_>>();
    let deadlocks = cycles(&wait_for);
    let lock_order_inversions = find_inversions(&order);
    Analysis {
        wait_for,
        deadlocks,
        lock_order_inversions,
        diagnostics,
        coverage: "declared lock events only; SQL statements, isolation behavior, implicit locks, and engine-specific semantics are not inferred".into(),
    }
}

/// Finds one deterministic simple cycle witness for each cyclic strongly connected
/// component. This keeps analysis linear in the graph size even when a component
/// contains exponentially many simple cycles.
fn cycles(edges: &[WaitEdge]) -> Vec<Cycle> {
    let mut graph = BTreeMap::<String, Vec<(String, String)>>::new();
    let mut reverse = BTreeMap::<String, Vec<String>>::new();
    for edge in edges {
        graph
            .entry(edge.waiter.clone())
            .or_default()
            .push((edge.blocker.clone(), edge.resource.clone()));
        graph.entry(edge.blocker.clone()).or_default();
        reverse
            .entry(edge.blocker.clone())
            .or_default()
            .push(edge.waiter.clone());
        reverse.entry(edge.waiter.clone()).or_default();
    }
    for neighbors in graph.values_mut() {
        neighbors.sort();
        neighbors.dedup();
    }
    for neighbors in reverse.values_mut() {
        neighbors.sort();
        neighbors.dedup();
    }

    let nodes = graph.keys().cloned().collect::<Vec<_>>();
    let mut visited = BTreeSet::new();
    let mut finish_order = Vec::with_capacity(nodes.len());
    for start in &nodes {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut stack = vec![(start.clone(), 0_usize)];
        while let Some((node, next_index)) = stack.last_mut() {
            let neighbors = &graph[node];
            if *next_index < neighbors.len() {
                let next = neighbors[*next_index].0.clone();
                *next_index += 1;
                if visited.insert(next.clone()) {
                    stack.push((next, 0));
                }
            } else {
                finish_order.push(node.clone());
                stack.pop();
            }
        }
    }

    let mut assigned = BTreeSet::new();
    let mut found = BTreeMap::<(Vec<String>, Vec<String>), Cycle>::new();
    for start in finish_order.into_iter().rev() {
        if !assigned.insert(start.clone()) {
            continue;
        }
        let mut component = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            component.insert(node.clone());
            for previous in &reverse[&node] {
                if assigned.insert(previous.clone()) {
                    stack.push(previous.clone());
                }
            }
        }

        let root = component.first().expect("SCC is non-empty").clone();
        let first_edge = graph[&root]
            .iter()
            .find(|(next, _)| component.contains(next));
        let Some((next, first_resource)) = first_edge else {
            continue;
        };
        if component.len() == 1 && next != &root {
            continue;
        }
        if next == &root {
            let cycle = Cycle {
                transactions: vec![root.clone()],
                resources: vec![first_resource.clone()],
            };
            found.insert((cycle.transactions.clone(), cycle.resources.clone()), cycle);
            continue;
        }

        let mut parent = BTreeMap::<String, (String, String)>::new();
        let mut reached = BTreeSet::from([next.clone()]);
        let mut queue = VecDeque::from([next.clone()]);
        while let Some(node) = queue.pop_front() {
            if node == root {
                break;
            }
            for (neighbor, resource) in &graph[&node] {
                if component.contains(neighbor) && reached.insert(neighbor.clone()) {
                    parent.insert(neighbor.clone(), (node.clone(), resource.clone()));
                    queue.push_back(neighbor.clone());
                }
            }
        }

        let mut reverse_path = Vec::<(String, String, String)>::new();
        let mut node = root.clone();
        while node != *next {
            let (previous, resource) = parent
                .get(&node)
                .expect("strongly connected component has a path to its root")
                .clone();
            reverse_path.push((previous.clone(), node, resource));
            node = previous;
        }
        reverse_path.reverse();

        let mut transactions = vec![root.clone(), next.clone()];
        let mut resources = vec![first_resource.clone()];
        for (_, destination, resource) in reverse_path {
            resources.push(resource);
            if destination != root {
                transactions.push(destination);
            }
        }
        let cycle = Cycle {
            transactions,
            resources,
        };
        found.insert((cycle.transactions.clone(), cycle.resources.clone()), cycle);
    }
    found.into_values().collect()
}

fn find_inversions(order: &BTreeMap<(String, String), BTreeSet<String>>) -> Vec<Inversion> {
    let mut result = BTreeSet::new();
    for ((first_resource, second_resource), first_transactions) in order {
        if first_resource >= second_resource {
            continue;
        }
        if let Some(second_transactions) =
            order.get(&(second_resource.clone(), first_resource.clone()))
        {
            for first_transaction in first_transactions {
                for second_transaction in second_transactions {
                    result.insert(Inversion {
                        first_transaction: first_transaction.clone(),
                        second_transaction: second_transaction.clone(),
                        first_resource: first_resource.clone(),
                        second_resource: second_resource.clone(),
                    });
                }
            }
        }
    }
    result.into_iter().collect()
}
