use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub type Timestamp = u64;
pub type TxId = String;
pub type Key = String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Read { key: Key },
    Write { key: Key, value: i64 },
    Assert { predicate: Predicate },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Predicate {
    Equals { key: Key, value: i64 },
    AtLeast { key: Key, value: i64 },
    SumAtMost { keys: Vec<Key>, value: i64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub id: TxId,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub timestamp: Timestamp,
    pub values: BTreeMap<Key, i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub timestamp: Timestamp,
    pub transaction: Option<TxId>,
    pub value: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct VersionChain {
    versions: BTreeMap<Key, Vec<Version>>,
}

impl VersionChain {
    pub fn from_initial(values: BTreeMap<Key, i64>) -> Self {
        let versions = values
            .into_iter()
            .map(|(key, value)| {
                (
                    key,
                    vec![Version {
                        timestamp: 0,
                        transaction: None,
                        value,
                    }],
                )
            })
            .collect();
        Self { versions }
    }

    pub fn visible(&self, key: &str, at: Timestamp) -> Option<&Version> {
        self.versions
            .get(key)?
            .iter()
            .rev()
            .find(|version| version.timestamp <= at)
    }

    pub fn read(&self, key: &str, at: Timestamp) -> Option<i64> {
        self.visible(key, at).map(|version| version.value)
    }

    fn latest_timestamp(&self, key: &str) -> Option<Timestamp> {
        self.versions
            .get(key)?
            .last()
            .map(|version| version.timestamp)
    }

    fn append(&mut self, key: Key, version: Version) {
        self.versions.entry(key).or_default().push(version);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Key, &[Version])> {
        self.versions
            .iter()
            .map(|(key, versions)| (key, versions.as_slice()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitOrder {
    Schedule,
    ReverseSchedule,
    TransactionId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictPolicy {
    AbortLaterWriter,
    AbortAllConflicting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub transactions: Vec<Transaction>,
    pub commit_order: CommitOrder,
    pub conflict_policy: ConflictPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxStatus {
    Committed { timestamp: Timestamp },
    Aborted { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredicateObservation {
    pub transaction: TxId,
    pub predicate: Predicate,
    pub observed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnomalyKind {
    WriteWrite,
    WriteSkew,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anomaly {
    pub kind: AnomalyKind,
    pub transactions: Vec<TxId>,
    pub predicates: Vec<PredicateObservation>,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimulationResult {
    pub statuses: BTreeMap<TxId, TxStatus>,
    pub snapshots: BTreeMap<TxId, Snapshot>,
    pub read_sets: BTreeMap<TxId, BTreeSet<Key>>,
    pub write_sets: BTreeMap<TxId, BTreeSet<Key>>,
    pub predicate_observations: Vec<PredicateObservation>,
    pub versions: VersionChain,
    pub anomalies: Vec<Anomaly>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    DuplicateTransaction(TxId),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateTransaction(id) => write!(f, "duplicate transaction id {id}"),
        }
    }
}
impl std::error::Error for SimError {}

impl Schedule {
    pub fn execute(&self, initial: BTreeMap<Key, i64>) -> Result<SimulationResult, SimError> {
        let mut ids = BTreeSet::new();
        for transaction in &self.transactions {
            if !ids.insert(transaction.id.clone()) {
                return Err(SimError::DuplicateTransaction(transaction.id.clone()));
            }
        }
        let mut versions = VersionChain::from_initial(initial);
        let mut snapshots = BTreeMap::new();
        let mut read_sets = BTreeMap::new();
        let mut write_sets = BTreeMap::new();
        let mut staged = BTreeMap::<TxId, BTreeMap<Key, i64>>::new();
        let mut observations = Vec::new();

        for (index, tx) in self.transactions.iter().enumerate() {
            let timestamp = index as Timestamp;
            let mut values = BTreeMap::new();
            for (key, _) in versions.iter() {
                if let Some(value) = versions.read(key, timestamp) {
                    values.insert(key.clone(), value);
                }
            }
            let snapshot = Snapshot { timestamp, values };
            let mut reads = BTreeSet::new();
            let mut writes = BTreeMap::new();
            for operation in &tx.operations {
                match operation {
                    Operation::Read { key } => {
                        reads.insert(key.clone());
                    }
                    Operation::Write { key, value } => {
                        writes.insert(key.clone(), *value);
                    }
                    Operation::Assert { predicate } => {
                        for key in predicate.keys() {
                            reads.insert(key.clone());
                        }
                        observations.push(PredicateObservation {
                            transaction: tx.id.clone(),
                            predicate: predicate.clone(),
                            observed: predicate.evaluate(&snapshot.values),
                        });
                    }
                }
            }
            snapshots.insert(tx.id.clone(), snapshot);
            read_sets.insert(tx.id.clone(), reads);
            write_sets.insert(tx.id.clone(), writes.keys().cloned().collect());
            staged.insert(tx.id.clone(), writes);
        }

        let mut order: Vec<usize> = (0..self.transactions.len()).collect();
        match self.commit_order {
            CommitOrder::Schedule => {}
            CommitOrder::ReverseSchedule => order.reverse(),
            CommitOrder::TransactionId => {
                order.sort_by(|a, b| self.transactions[*a].id.cmp(&self.transactions[*b].id))
            }
        }
        let mut statuses = BTreeMap::new();
        let mut timestamp = self.transactions.len() as Timestamp;
        let mut write_conflicts = Vec::new();
        let mut conflicting_ids = BTreeSet::new();
        for index in order {
            let tx = &self.transactions[index];
            let snapshot_ts = snapshots[&tx.id].timestamp;
            let writes = &staged[&tx.id];
            let conflicting: Vec<_> = writes
                .keys()
                .filter_map(|key| {
                    versions
                        .latest_timestamp(key)
                        .filter(|latest| *latest > snapshot_ts)
                        .map(|latest| (key.clone(), latest))
                })
                .collect();
            if !conflicting.is_empty() {
                conflicting_ids.insert(tx.id.clone());
                for (key, latest) in &conflicting {
                    let prior = versions
                        .visible(key, *latest)
                        .and_then(|version| version.transaction.clone())
                        .unwrap_or_else(|| "initial-state".to_string());
                    conflicting_ids.insert(prior.clone());
                    write_conflicts.push((tx.id.clone(), prior, key.clone(), *latest));
                }
                statuses.insert(
                    tx.id.clone(),
                    TxStatus::Aborted {
                        reason: format!(
                            "write-write conflict on {}",
                            conflicting
                                .iter()
                                .map(|(key, _)| key.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        ),
                    },
                );
                continue;
            }
            for (key, value) in writes {
                versions.append(
                    key.clone(),
                    Version {
                        timestamp,
                        transaction: Some(tx.id.clone()),
                        value: *value,
                    },
                );
            }
            statuses.insert(tx.id.clone(), TxStatus::Committed { timestamp });
            timestamp += 1;
        }

        if self.conflict_policy == ConflictPolicy::AbortAllConflicting {
            for id in &conflicting_ids {
                if matches!(statuses.get(id), Some(TxStatus::Committed { .. })) {
                    statuses.insert(
                        id.clone(),
                        TxStatus::Aborted {
                            reason: "write-write conflict group aborted by policy".into(),
                        },
                    );
                }
            }
            if !conflicting_ids.is_empty() {
                let mut rebuilt = VersionChain::from_initial(
                    snapshots
                        .values()
                        .next()
                        .map(|snapshot| snapshot.values.clone())
                        .unwrap_or_default(),
                );
                let mut committed: Vec<_> = statuses
                    .iter()
                    .filter_map(|(id, status)| match status {
                        TxStatus::Committed { timestamp } => Some((*timestamp, id.clone())),
                        TxStatus::Aborted { .. } => None,
                    })
                    .collect();
                committed.sort();
                for (commit_ts, id) in committed {
                    for (key, value) in &staged[&id] {
                        rebuilt.append(
                            key.clone(),
                            Version {
                                timestamp: commit_ts,
                                transaction: Some(id.clone()),
                                value: *value,
                            },
                        );
                    }
                }
                versions = rebuilt;
            }
        }
        let anomalies = detect_anomalies(
            &statuses,
            &write_conflicts,
            &self.transactions,
            &observations,
            &read_sets,
            &write_sets,
        );
        Ok(SimulationResult {
            statuses,
            snapshots,
            read_sets,
            write_sets,
            predicate_observations: observations,
            versions,
            anomalies,
        })
    }
}

impl Predicate {
    fn keys(&self) -> Vec<Key> {
        match self {
            Self::Equals { key, .. } | Self::AtLeast { key, .. } => vec![key.clone()],
            Self::SumAtMost { keys, .. } => keys.clone(),
        }
    }
    fn evaluate(&self, values: &BTreeMap<Key, i64>) -> bool {
        match self {
            Self::Equals { key, value } => values.get(key) == Some(value),
            Self::AtLeast { key, value } => values.get(key).is_some_and(|current| current >= value),
            Self::SumAtMost { keys, value } => {
                keys.iter()
                    .map(|key| values.get(key).copied().unwrap_or(0) as i128)
                    .sum::<i128>()
                    <= *value as i128
            }
        }
    }
}

fn detect_anomalies(
    statuses: &BTreeMap<TxId, TxStatus>,
    conflicts: &[(TxId, TxId, Key, Timestamp)],
    transactions: &[Transaction],
    observations: &[PredicateObservation],
    read_sets: &BTreeMap<TxId, BTreeSet<Key>>,
    write_sets: &BTreeMap<TxId, BTreeSet<Key>>,
) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    for (writer, prior, key, timestamp) in conflicts {
        anomalies.push(Anomaly { kind: AnomalyKind::WriteWrite, transactions: vec![prior.clone(), writer.clone()], predicates: Vec::new(), evidence: vec![format!("{prior} committed a newer version of {key} at timestamp {timestamp} after {writer}'s snapshot") ] });
    }
    let committed: BTreeSet<_> = statuses
        .iter()
        .filter_map(|(id, status)| {
            matches!(status, TxStatus::Committed { .. }).then_some(id.clone())
        })
        .collect();
    let mut pairs = BTreeSet::new();
    for a in &committed {
        for b in &committed {
            if a >= b {
                continue;
            }
            let a_writes = &write_sets[a];
            let b_writes = &write_sets[b];
            let a_reads = &read_sets[a];
            let b_reads = &read_sets[b];
            let anti_a: Vec<_> = a_writes.intersection(b_reads).cloned().collect();
            let anti_b: Vec<_> = b_writes.intersection(a_reads).cloned().collect();
            if !anti_a.is_empty()
                && !anti_b.is_empty()
                && a_writes.is_disjoint(b_writes)
                && pairs.insert((a.clone(), b.clone()))
            {
                let relevant: Vec<_> = observations
                    .iter()
                    .filter(|observation| {
                        observation.transaction == *a || observation.transaction == *b
                    })
                    .cloned()
                    .collect();
                let pred_text = relevant
                    .iter()
                    .map(|o| {
                        format!(
                            "{} observed {} = {}",
                            o.transaction,
                            predicate_name(&o.predicate),
                            o.observed
                        )
                    })
                    .collect::<Vec<_>>();
                anomalies.push(Anomaly {
                    kind: AnomalyKind::WriteSkew,
                    transactions: vec![a.clone(), b.clone()],
                    predicates: relevant,
                    evidence: vec![
                        format!(
                            "{} wrote {:?}, read {:?}; {} wrote {:?}, read {:?}",
                            a, a_writes, a_reads, b, b_writes, b_reads
                        ),
                        format!(
                            "concurrent anti-dependencies on keys {:?} and {:?}",
                            anti_a, anti_b
                        ),
                    ]
                    .into_iter()
                    .chain(pred_text)
                    .collect(),
                });
            }
        }
    }
    let _ = transactions;
    anomalies
}

fn predicate_name(predicate: &Predicate) -> String {
    match predicate {
        Predicate::Equals { key, value } => format!("{key} == {value}"),
        Predicate::AtLeast { key, value } => format!("{key} >= {value}"),
        Predicate::SumAtMost { keys, value } => format!("sum({}) <= {value}", keys.join(",")),
    }
}

#[derive(Clone, Debug)]
pub struct SeededGenerator {
    state: u64,
}
impl SeededGenerator {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }
    fn next(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.state
    }
    pub fn schedule(
        &mut self,
        transaction_count: usize,
        key_count: usize,
        operations_per_transaction: usize,
    ) -> Schedule {
        let key_count = key_count.max(1);
        let mut transactions = Vec::with_capacity(transaction_count);
        for index in 0..transaction_count {
            let mut operations = Vec::with_capacity(operations_per_transaction);
            for _ in 0..operations_per_transaction {
                let key = format!("k{}", self.next() as usize % key_count);
                if self.next() & 1 == 0 {
                    operations.push(Operation::Read { key });
                } else {
                    operations.push(Operation::Write {
                        key,
                        value: (self.next() % 101) as i64,
                    });
                }
            }
            transactions.push(Transaction {
                id: format!("tx{index:04}"),
                operations,
            });
        }
        Schedule {
            transactions,
            commit_order: CommitOrder::Schedule,
            conflict_policy: ConflictPolicy::AbortLaterWriter,
        }
    }
}
