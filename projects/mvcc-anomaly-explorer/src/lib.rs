use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const DEFAULT_MAX_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_SCHEDULES: usize = 10_000;
pub const MAX_TRANSACTIONS: usize = 12;
pub const MAX_OPERATIONS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub transactions: Vec<Transaction>,
    /// Transaction identifiers in candidate commit order. Every transaction must appear once.
    pub commit_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    /// Maximum 1-based commit-order position visible at transaction start. Zero is the initial state.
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
pub struct Version {
    pub writer: String,
    /// Candidate commit-order position, or null for a transaction's own uncommitted write.
    pub commit_sequence: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadObservation {
    pub transaction: String,
    pub key: String,
    pub snapshot: usize,
    /// Null denotes the initial database version.
    pub visible_version: Option<Version>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub classification: String,
    /// Transaction IDs needed to witness the finding. For a cycle this follows its directed path.
    pub witness: Vec<String>,
    /// Replayable schedule fragment containing the witness transactions and required read sources.
    pub witness_schedule: Schedule,
    /// Directed transaction cycle without a repeated closing ID.
    pub cycle: Vec<String>,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    pub findings: Vec<Finding>,
    pub aborted_transactions: Vec<String>,
    pub read_observations: Vec<ReadObservation>,
    pub conflict_edges: Vec<ConflictEdge>,
    pub bounds: Bounds,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    AntiDependency,
    WriteRead,
    WriteWrite,
}

impl ConflictKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::AntiDependency => "anti_dependency",
            Self::WriteRead => "write_read",
            Self::WriteWrite => "write_write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConflictEdge {
    pub from: String,
    pub to: String,
    pub kind: ConflictKind,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub schedules_examined: usize,
    pub schedules_limit: usize,
    pub max_transactions: usize,
    pub max_operations: usize,
}

#[derive(Debug, Clone)]
struct WriteConflict {
    writer: String,
    victim: String,
    key: String,
    sequence: usize,
    snapshot: usize,
}

#[derive(Debug, Default)]
struct History {
    versions: BTreeMap<String, Vec<Version>>,
    committed: BTreeSet<String>,
    aborted: Vec<String>,
    write_conflicts: Vec<WriteConflict>,
    read_observations: Vec<ReadObservation>,
    conflict_edges: BTreeSet<ConflictEdge>,
    graph_edges: BTreeSet<ConflictEdge>,
}

#[derive(Debug, Default)]
struct RequiredOperations {
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
}

/// Parses bounded JSON Lines input into validated schedules.
///
/// # Errors
/// Returns an error for oversized input, malformed JSON, or an invalid schedule.
pub fn parse_jsonl(
    input: &str,
    max_bytes: usize,
    max_schedules: usize,
) -> Result<Vec<Schedule>, String> {
    if input.len() > max_bytes {
        return Err(format!("input exceeds {max_bytes} bytes"));
    }

    let mut schedules = Vec::new();
    for (line_index, text) in input.lines().enumerate() {
        if text.trim().is_empty() {
            continue;
        }
        if schedules.len() >= max_schedules {
            return Err(format!("input exceeds {max_schedules} schedules"));
        }

        let schedule: Schedule = serde_json::from_str(text)
            .map_err(|error| format!("line {}: invalid schedule JSON: {error}", line_index + 1))?;
        validate(&schedule).map_err(|error| format!("line {}: {error}", line_index + 1))?;
        schedules.push(schedule);
    }
    Ok(schedules)
}

/// Checks schedule limits, identifiers, snapshots, and commit ordering.
///
/// # Errors
/// Returns an error when any schedule invariant is violated.
pub fn validate(schedule: &Schedule) -> Result<(), String> {
    if schedule.transactions.is_empty() || schedule.transactions.len() > MAX_TRANSACTIONS {
        return Err(format!(
            "schedule must contain 1..={MAX_TRANSACTIONS} transactions"
        ));
    }

    let mut transaction_ids = BTreeSet::new();
    let mut operation_count = 0_usize;
    for transaction in &schedule.transactions {
        if transaction.id.is_empty() || !transaction_ids.insert(transaction.id.clone()) {
            return Err("transaction identifiers must be non-empty and unique".into());
        }
        operation_count = operation_count.saturating_add(transaction.operations.len());
        for operation in &transaction.operations {
            let key = match operation {
                Operation::Read { key } | Operation::Write { key } => key,
            };
            if key.is_empty() {
                return Err("keys must be non-empty".into());
            }
        }
    }
    if operation_count > MAX_OPERATIONS {
        return Err(format!("schedule exceeds {MAX_OPERATIONS} operations"));
    }

    let order_ids: BTreeSet<_> = schedule.commit_order.iter().cloned().collect();
    if order_ids.len() != schedule.transactions.len()
        || order_ids != transaction_ids
        || schedule.commit_order.len() != transaction_ids.len()
    {
        return Err("commit_order must contain every transaction exactly once".into());
    }

    let positions: BTreeMap<_, _> = schedule
        .commit_order
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index + 1))
        .collect();
    for transaction in &schedule.transactions {
        let position = positions
            .get(transaction.id.as_str())
            .copied()
            .ok_or_else(|| {
                format!(
                    "transaction {} is missing from commit_order",
                    transaction.id
                )
            })?;
        if transaction.snapshot >= position {
            return Err(format!(
                "transaction {} snapshot must precede its commit-order position",
                transaction.id
            ));
        }
    }
    Ok(())
}

/// Analyzes a single schedule with bounds appropriate for a one-record input.
///
/// # Errors
/// Returns an error if the schedule is invalid.
pub fn analyze(schedule: &Schedule) -> Result<Analysis, String> {
    analyze_with_bounds(schedule, 1, 1)
}

/// Analyzes a schedule while reporting the input batch's exploration bounds.
///
/// # Errors
/// Returns an error if the schedule is invalid or the supplied bounds are inconsistent.
pub fn analyze_with_bounds(
    schedule: &Schedule,
    schedules_examined: usize,
    schedules_limit: usize,
) -> Result<Analysis, String> {
    validate(schedule)?;
    if schedules_examined == 0 || schedules_examined > schedules_limit {
        return Err("schedule exploration bounds are inconsistent".into());
    }

    let history = build_history(schedule)?;
    let findings = classify_findings(schedule, &history);

    Ok(Analysis {
        findings,
        aborted_transactions: history.aborted,
        read_observations: history.read_observations,
        conflict_edges: history.conflict_edges.into_iter().collect(),
        bounds: Bounds {
            schedules_examined,
            schedules_limit,
            max_transactions: MAX_TRANSACTIONS,
            max_operations: MAX_OPERATIONS,
        },
    })
}

fn build_history(schedule: &Schedule) -> Result<History, String> {
    let transactions: BTreeMap<_, _> = schedule
        .transactions
        .iter()
        .map(|transaction| (transaction.id.as_str(), transaction))
        .collect();
    let mut history = History::default();

    for (index, transaction_id) in schedule.commit_order.iter().enumerate() {
        let transaction = transactions
            .get(transaction_id.as_str())
            .copied()
            .ok_or_else(|| format!("transaction {transaction_id} is missing"))?;
        process_transaction(&mut history, transaction, index + 1)?;
    }
    add_anti_dependencies(&mut history)?;
    Ok(history)
}

fn process_transaction(
    history: &mut History,
    transaction: &Transaction,
    position: usize,
) -> Result<(), String> {
    let write_keys = transaction_write_keys(transaction);
    let conflicts = find_write_conflicts(history, transaction, &write_keys)?;
    let is_aborted = !conflicts.is_empty();
    if is_aborted {
        history.aborted.push(transaction.id.clone());
        history.write_conflicts.extend(conflicts);
    } else {
        history.committed.insert(transaction.id.clone());
    }

    observe_operations(history, transaction, is_aborted);
    if !is_aborted {
        record_committed_writes(history, transaction, &write_keys, position);
    }
    Ok(())
}

fn transaction_write_keys(transaction: &Transaction) -> BTreeSet<&str> {
    transaction
        .operations
        .iter()
        .filter_map(|operation| match operation {
            Operation::Write { key } => Some(key.as_str()),
            Operation::Read { .. } => None,
        })
        .collect()
}

fn find_write_conflicts(
    history: &mut History,
    transaction: &Transaction,
    write_keys: &BTreeSet<&str>,
) -> Result<Vec<WriteConflict>, String> {
    let mut conflicts = Vec::new();
    for key in write_keys {
        if let Some(prior_versions) = history.versions.get(*key) {
            for prior in prior_versions {
                let sequence = prior
                    .commit_sequence
                    .ok_or_else(|| "committed version is missing its commit sequence".to_owned())?;
                if sequence > transaction.snapshot {
                    conflicts.push(WriteConflict {
                        writer: prior.writer.clone(),
                        victim: transaction.id.clone(),
                        key: (*key).to_owned(),
                        sequence,
                        snapshot: transaction.snapshot,
                    });
                    history.conflict_edges.insert(ConflictEdge {
                        from: prior.writer.clone(),
                        to: transaction.id.clone(),
                        kind: ConflictKind::WriteWrite,
                        key: (*key).to_owned(),
                    });
                }
            }
        }
    }
    Ok(conflicts)
}

fn observe_operations(history: &mut History, transaction: &Transaction, is_aborted: bool) {
    let mut local_writes = BTreeSet::new();
    for operation in &transaction.operations {
        match operation {
            Operation::Read { key } => {
                let version = if local_writes.contains(key) {
                    Some(Version {
                        writer: transaction.id.clone(),
                        commit_sequence: None,
                    })
                } else {
                    visible_version(&history.versions, key, transaction.snapshot)
                };
                history.read_observations.push(ReadObservation {
                    transaction: transaction.id.clone(),
                    key: key.clone(),
                    snapshot: transaction.snapshot,
                    visible_version: version.clone(),
                });

                if !is_aborted {
                    if let Some(version) = version {
                        if version.writer != transaction.id {
                            let edge = ConflictEdge {
                                from: version.writer,
                                to: transaction.id.clone(),
                                kind: ConflictKind::WriteRead,
                                key: key.clone(),
                            };
                            history.graph_edges.insert(edge.clone());
                            history.conflict_edges.insert(edge);
                        }
                    }
                }
            }
            Operation::Write { key } => {
                local_writes.insert(key.clone());
            }
        }
    }
}

fn record_committed_writes(
    history: &mut History,
    transaction: &Transaction,
    write_keys: &BTreeSet<&str>,
    position: usize,
) {
    for key in write_keys {
        if let Some(prior_versions) = history.versions.get(*key) {
            for prior in prior_versions {
                let edge = ConflictEdge {
                    from: prior.writer.clone(),
                    to: transaction.id.clone(),
                    kind: ConflictKind::WriteWrite,
                    key: (*key).to_owned(),
                };
                history.graph_edges.insert(edge.clone());
                history.conflict_edges.insert(edge);
            }
        }
        history
            .versions
            .entry((*key).to_owned())
            .or_default()
            .push(Version {
                writer: transaction.id.clone(),
                commit_sequence: Some(position),
            });
    }
}

fn add_anti_dependencies(history: &mut History) -> Result<(), String> {
    let mut edges = Vec::new();
    for observation in &history.read_observations {
        if !history.committed.contains(&observation.transaction)
            || observation
                .visible_version
                .as_ref()
                .is_some_and(|version| version.writer == observation.transaction)
        {
            continue;
        }
        if let Some(later_versions) = history.versions.get(&observation.key) {
            for version in later_versions {
                let sequence = version
                    .commit_sequence
                    .ok_or_else(|| "committed version is missing its commit sequence".to_owned())?;
                if sequence > observation.snapshot && version.writer != observation.transaction {
                    edges.push(ConflictEdge {
                        from: observation.transaction.clone(),
                        to: version.writer.clone(),
                        kind: ConflictKind::AntiDependency,
                        key: observation.key.clone(),
                    });
                }
            }
        }
    }
    for edge in edges {
        history.graph_edges.insert(edge.clone());
        history.conflict_edges.insert(edge);
    }
    Ok(())
}

fn classify_findings(schedule: &Schedule, history: &History) -> Vec<Finding> {
    let mut findings = findings_for_write_conflicts(schedule, &history.write_conflicts);
    if let Some(cycle) = find_shortest_cycle(&history.graph_edges) {
        let is_write_skew = is_two_transaction_write_skew(&cycle, &history.graph_edges, schedule);
        let witness_schedule = cycle_witness_schedule(schedule, history, &cycle);
        findings.push(Finding {
            classification: if is_write_skew {
                "write_skew".into()
            } else {
                "serialization_cycle".into()
            },
            witness: cycle.clone(),
            witness_schedule,
            explanation: explain_cycle(&cycle, &history.graph_edges),
            cycle,
        });
    } else if findings.is_empty() {
        findings.push(Finding {
            classification: "serializable".into(),
            witness: schedule.commit_order.clone(),
            witness_schedule: schedule.clone(),
            cycle: Vec::new(),
            explanation: "the committed transactions have an acyclic conflict graph".into(),
        });
    }
    findings
}

fn findings_for_write_conflicts(schedule: &Schedule, conflicts: &[WriteConflict]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut reported_victims = BTreeSet::new();
    for conflict in conflicts {
        if reported_victims.insert(conflict.victim.clone()) {
            let mut required = BTreeMap::new();
            required
                .entry(conflict.writer.clone())
                .or_insert_with(RequiredOperations::default)
                .writes
                .insert(conflict.key.clone());
            required
                .entry(conflict.victim.clone())
                .or_insert_with(RequiredOperations::default)
                .writes
                .insert(conflict.key.clone());
            findings.push(Finding {
                classification: "first_committer_wins_abort".into(),
                witness: vec![conflict.writer.clone(), conflict.victim.clone()],
                witness_schedule: reduced_witness_schedule(schedule, &required),
                cycle: Vec::new(),
                explanation: format!(
                    "{} committed a write to {} at sequence {}, after {}'s snapshot {}; {} must abort under first-committer-wins",
                    conflict.writer,
                    conflict.key,
                    conflict.sequence,
                    conflict.victim,
                    conflict.snapshot,
                    conflict.victim
                ),
            });
        }
    }
    findings
}

fn cycle_witness_schedule(schedule: &Schedule, history: &History, cycle: &[String]) -> Schedule {
    let mut required = BTreeMap::new();
    for (index, from) in cycle.iter().enumerate() {
        let to = &cycle[(index + 1) % cycle.len()];
        let Some(edge) = history
            .graph_edges
            .iter()
            .find(|edge| edge.from == *from && edge.to == *to)
        else {
            continue;
        };
        match &edge.kind {
            ConflictKind::AntiDependency => {
                require_read(&mut required, &edge.from, &edge.key);
                require_write(&mut required, &edge.to, &edge.key);
            }
            ConflictKind::WriteRead => {
                require_write(&mut required, &edge.from, &edge.key);
                require_read(&mut required, &edge.to, &edge.key);
            }
            ConflictKind::WriteWrite => {
                require_write(&mut required, &edge.from, &edge.key);
                require_write(&mut required, &edge.to, &edge.key);
            }
        }
    }

    let read_sources: Vec<_> = required
        .iter()
        .flat_map(|(transaction_id, operations)| {
            operations.reads.iter().filter_map(|key| {
                history
                    .read_observations
                    .iter()
                    .find(|observation| {
                        observation.transaction == *transaction_id && observation.key == *key
                    })
                    .and_then(|observation| observation.visible_version.as_ref())
                    .filter(|version| version.writer != *transaction_id)
                    .map(|version| (version.writer.clone(), key.clone()))
            })
        })
        .collect();
    for (writer, key) in read_sources {
        require_write(&mut required, &writer, &key);
    }
    reduced_witness_schedule(schedule, &required)
}

fn require_read(required: &mut BTreeMap<String, RequiredOperations>, transaction: &str, key: &str) {
    required
        .entry(transaction.to_owned())
        .or_default()
        .reads
        .insert(key.to_owned());
}

fn require_write(
    required: &mut BTreeMap<String, RequiredOperations>,
    transaction: &str,
    key: &str,
) {
    required
        .entry(transaction.to_owned())
        .or_default()
        .writes
        .insert(key.to_owned());
}

fn reduced_witness_schedule(
    schedule: &Schedule,
    required: &BTreeMap<String, RequiredOperations>,
) -> Schedule {
    let commit_order: Vec<_> = schedule
        .commit_order
        .iter()
        .filter(|transaction_id| required.contains_key(*transaction_id))
        .cloned()
        .collect();
    let transactions = schedule
        .transactions
        .iter()
        .filter_map(|transaction| {
            let operations_required = required.get(&transaction.id)?;
            let visible_positions = schedule
                .commit_order
                .iter()
                .take(transaction.snapshot)
                .filter(|transaction_id| required.contains_key(*transaction_id))
                .count();
            let mut reduced = transaction.clone();
            reduced.snapshot = visible_positions;
            reduced.operations = minimal_operations(transaction, operations_required);
            Some(reduced)
        })
        .collect();
    Schedule {
        transactions,
        commit_order,
    }
}

fn minimal_operations(transaction: &Transaction, required: &RequiredOperations) -> Vec<Operation> {
    let mut selected_reads = BTreeSet::new();
    let mut selected_writes = BTreeSet::new();
    let mut prior_writes = BTreeSet::new();
    let mut selected_indices = BTreeSet::new();

    for (index, operation) in transaction.operations.iter().enumerate() {
        match operation {
            Operation::Read { key }
                if required.reads.contains(key)
                    && !prior_writes.contains(key)
                    && selected_reads.insert(key.clone()) =>
            {
                selected_indices.insert(index);
            }
            Operation::Write { key } => {
                if required.writes.contains(key) && selected_writes.insert(key.clone()) {
                    selected_indices.insert(index);
                }
                prior_writes.insert(key.clone());
            }
            Operation::Read { .. } => {}
        }
    }

    transaction
        .operations
        .iter()
        .enumerate()
        .filter(|(index, _)| selected_indices.contains(index))
        .map(|(_, operation)| operation.clone())
        .collect()
}

fn visible_version(
    versions: &BTreeMap<String, Vec<Version>>,
    key: &str,
    snapshot: usize,
) -> Option<Version> {
    versions.get(key).and_then(|history| {
        history
            .iter()
            .filter(|version| {
                version
                    .commit_sequence
                    .is_some_and(|sequence| sequence <= snapshot)
            })
            .max_by_key(|version| version.commit_sequence)
            .cloned()
    })
}

fn find_shortest_cycle(edges: &BTreeSet<ConflictEdge>) -> Option<Vec<String>> {
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in edges {
        graph
            .entry(edge.from.clone())
            .or_default()
            .insert(edge.to.clone());
        graph.entry(edge.to.clone()).or_default();
    }

    let mut shortest: Option<Vec<String>> = None;
    for start in graph.keys() {
        let mut queue = VecDeque::from([start.clone()]);
        let mut parent = BTreeMap::from([(start.clone(), None::<String>)]);
        while let Some(current) = queue.pop_front() {
            if let Some(neighbors) = graph.get(&current) {
                for next in neighbors {
                    if next == start && current != *start {
                        if let Some(candidate) = reconstruct_cycle(start, &current, &parent) {
                            let should_replace = shortest.as_ref().is_none_or(|existing| {
                                candidate.len() < existing.len()
                                    || (candidate.len() == existing.len() && candidate < *existing)
                            });
                            if should_replace {
                                shortest = Some(candidate);
                            }
                        }
                    } else if next > start && !parent.contains_key(next) {
                        parent.insert(next.clone(), Some(current.clone()));
                        queue.push_back(next.clone());
                    }
                }
            }
        }
    }
    shortest
}

fn reconstruct_cycle(
    start: &str,
    end: &str,
    parent: &BTreeMap<String, Option<String>>,
) -> Option<Vec<String>> {
    let mut cycle = vec![end.to_owned()];
    let mut current = end;
    while current != start {
        let Some(Some(previous)) = parent.get(current) else {
            return None;
        };
        cycle.push(previous.clone());
        current = previous;
    }
    cycle.reverse();
    Some(cycle)
}

fn is_two_transaction_write_skew(
    cycle: &[String],
    edges: &BTreeSet<ConflictEdge>,
    schedule: &Schedule,
) -> bool {
    if cycle.len() != 2 {
        return false;
    }

    let first = &cycle[0];
    let second = &cycle[1];
    let has_anti_edge = |from: &str, to: &str| {
        edges.iter().any(|edge| {
            edge.from == from && edge.to == to && edge.kind == ConflictKind::AntiDependency
        })
    };
    if !has_anti_edge(first, second) || !has_anti_edge(second, first) {
        return false;
    }

    let Some(first_transaction) = schedule
        .transactions
        .iter()
        .find(|transaction| transaction.id == *first)
    else {
        return false;
    };
    let Some(second_transaction) = schedule
        .transactions
        .iter()
        .find(|transaction| transaction.id == *second)
    else {
        return false;
    };
    let first_writes = transaction_write_keys(first_transaction);
    let second_writes = transaction_write_keys(second_transaction);
    !first_writes.is_empty()
        && !second_writes.is_empty()
        && first_writes.is_disjoint(&second_writes)
}

fn explain_cycle(cycle: &[String], edges: &BTreeSet<ConflictEdge>) -> String {
    let mut explanation = Vec::new();
    for (index, from) in cycle.iter().enumerate() {
        let to = &cycle[(index + 1) % cycle.len()];
        if let Some(edge) = edges
            .iter()
            .find(|edge| edge.from == *from && edge.to == *to)
        {
            explanation.push(format!(
                "{} -> {} ({} on {})",
                edge.from,
                edge.to,
                edge.kind.as_str(),
                edge.key
            ));
        }
    }
    explanation.join("; ")
}
