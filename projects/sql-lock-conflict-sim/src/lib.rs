//! Deterministic event-driven SQL lock simulator.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    Shared,
    Exclusive,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Fairness {
    #[default]
    Fifo,
    CompatibleReaders,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    #[default]
    ReadCommitted,
    RepeatableRead,
    Serializable,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VictimPolicy {
    #[default]
    LowestId,
    Youngest,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Begin {
        tx: u64,
        #[serde(default)]
        at: u64,
    },
    Acquire {
        tx: u64,
        resource: String,
        mode: LockMode,
        #[serde(default)]
        at: u64,
        #[serde(default = "one")]
        hold: u64,
    },
    Release {
        tx: u64,
        resource: String,
        #[serde(default)]
        at: u64,
    },
    Commit {
        tx: u64,
        #[serde(default)]
        at: u64,
    },
}
fn one() -> u64 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    #[serde(default)]
    pub fairness: Fairness,
    #[serde(default)]
    pub isolation: Isolation,
    #[serde(default)]
    pub victim_policy: VictimPolicy,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub generated: Option<Generated>,
    pub actions: Vec<Action>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Generated {
    pub transactions: u64,
    pub resources: u64,
    #[serde(default = "one")]
    pub operations: u64,
    #[serde(default)]
    pub duration: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Event {
    pub tick: u64,
    pub kind: String,
    pub tx: Option<u64>,
    pub resource: Option<String>,
    pub detail: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Deadlock {
    pub tick: u64,
    pub cycle: Vec<u64>,
    pub victim: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, Default)]
pub struct Report {
    pub events: Vec<Event>,
    pub deadlocks: Vec<Deadlock>,
    pub blocking_duration: BTreeMap<u64, u64>,
    pub throughput: u64,
    pub conflicts: BTreeMap<String, u64>,
    pub completed: BTreeSet<u64>,
}

#[derive(Clone)]
struct Request {
    tx: u64,
    mode: LockMode,
    since: u64,
}
#[derive(Default)]
struct Resource {
    holders: BTreeMap<u64, LockMode>,
    queue: VecDeque<Request>,
}
#[derive(Clone)]
struct Tx {
    active: bool,
}

impl Workload {
    pub fn simulate(&self) -> Result<Report, String> {
        let mut actions = self.actions.clone();
        if let Some(g) = &self.generated {
            if g.transactions == 0 || g.resources == 0 {
                return Err("generated workload requires transactions and resources".into());
            }
            let mut state = self.seed.max(1);
            for tx in 1..=g.transactions {
                actions.push(Action::Begin { tx, at: 0 });
                for _op in 0..g.operations {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let resource = format!("r{}", state % g.resources);
                    let mode = if state & 1 == 0 {
                        LockMode::Shared
                    } else {
                        LockMode::Exclusive
                    };
                    let at = (state >> 8) % g.duration.saturating_add(1);
                    actions.push(Action::Acquire {
                        tx,
                        resource,
                        mode,
                        at,
                        hold: 1,
                    });
                }
                actions.push(Action::Commit {
                    tx,
                    at: g.duration.saturating_add(g.operations),
                });
            }
        }
        actions.sort_by_key(|a| match a {
            Action::Begin { at, .. }
            | Action::Acquire { at, .. }
            | Action::Release { at, .. }
            | Action::Commit { at, .. } => *at,
        });
        let mut report = Report::default();
        let mut txs: BTreeMap<u64, Tx> = BTreeMap::new();
        let mut resources: BTreeMap<String, Resource> = BTreeMap::new();
        let mut scheduled: BTreeMap<u64, Vec<(u64, String)>> = BTreeMap::new();
        for action in actions {
            let now = match &action {
                Action::Begin { at, .. }
                | Action::Acquire { at, .. }
                | Action::Release { at, .. }
                | Action::Commit { at, .. } => *at,
            };
            if let Some(due) = scheduled.remove(&now) {
                for (id, res) in due {
                    if let Some(r) = resources.get_mut(&res) {
                        r.holders.remove(&id);
                        report.events.push(event(
                            now,
                            "unlock",
                            Some(id),
                            Some(res.clone()),
                            "hold expired",
                        ));
                        drain(r, now, &mut report, &res);
                    }
                }
            }
            match action {
                Action::Begin { tx, at } => {
                    txs.insert(tx, Tx { active: true });
                    report
                        .events
                        .push(event(at, "begin", Some(tx), None, "transaction started"));
                }
                Action::Acquire {
                    tx,
                    resource,
                    mode,
                    at,
                    hold,
                } => {
                    if !txs.get(&tx).is_some_and(|t| t.active) {
                        return Err(format!("transaction {tx} is not active"));
                    }
                    let r = resources.entry(resource.clone()).or_default();
                    if can_grant(r, tx, mode)
                        && (self.fairness == Fairness::CompatibleReaders || r.queue.is_empty())
                    {
                        grant(
                            r,
                            tx,
                            mode,
                            at,
                            hold,
                            &mut scheduled,
                            &resource,
                            &mut report,
                        );
                    } else {
                        let blockers = blockers(r, tx, mode);
                        *report.conflicts.entry(resource.clone()).or_default() += 1;
                        report.events.push(event(
                            at,
                            "wait",
                            Some(tx),
                            Some(resource.clone()),
                            format!("blocked by {blockers:?}"),
                        ));
                        r.queue.push_back(Request {
                            tx,
                            mode,
                            since: at,
                        });
                    }
                }
                Action::Release { tx, resource, at } => {
                    if let Some(r) = resources.get_mut(&resource) {
                        if r.holders.remove(&tx).is_some() {
                            report.events.push(event(
                                at,
                                "unlock",
                                Some(tx),
                                Some(resource.clone()),
                                "explicit release",
                            ));
                            drain(r, at, &mut report, &resource);
                        }
                    }
                }
                Action::Commit { tx, at } => {
                    if let Some(t) = txs.get_mut(&tx) {
                        t.active = false;
                    }
                    for (res, r) in &mut resources {
                        if r.holders.remove(&tx).is_some() {
                            report.events.push(event(
                                at,
                                "unlock",
                                Some(tx),
                                Some(res.clone()),
                                "commit release",
                            ));
                            drain(r, at, &mut report, res);
                        }
                        r.queue.retain(|q| q.tx != tx);
                    }
                    report.completed.insert(tx);
                    report.events.push(event(
                        at,
                        "commit",
                        Some(tx),
                        None,
                        "transaction committed",
                    ));
                }
            }
            let graph = wait_graph(&resources);
            if let Some(cycle) = find_cycle(&graph) {
                let victim = match self.victim_policy {
                    VictimPolicy::LowestId => *cycle.iter().min().unwrap(),
                    VictimPolicy::Youngest => *cycle.iter().max().unwrap(),
                };
                report.deadlocks.push(Deadlock {
                    tick: now,
                    cycle: cycle.clone(),
                    victim,
                });
                report.events.push(event(
                    now,
                    "deadlock_victim",
                    Some(victim),
                    None,
                    format!("cycle {cycle:?}"),
                ));
                if let Some(t) = txs.get_mut(&victim) {
                    t.active = false;
                }
                for (res, r) in &mut resources {
                    r.holders.remove(&victim);
                    r.queue.retain(|q| q.tx != victim);
                    drain(r, now, &mut report, res);
                }
                report.completed.insert(victim);
            }
        }
        report.throughput = report.completed.len() as u64;
        Ok(report)
    }
}
fn event(
    tick: u64,
    kind: &str,
    tx: Option<u64>,
    resource: Option<String>,
    detail: impl Into<String>,
) -> Event {
    Event {
        tick,
        kind: kind.into(),
        tx,
        resource,
        detail: detail.into(),
    }
}
fn can_grant(r: &Resource, tx: u64, m: LockMode) -> bool {
    r.holders
        .iter()
        .all(|(id, held)| *id == tx || m == LockMode::Shared && *held == LockMode::Shared)
}
fn blockers(r: &Resource, tx: u64, m: LockMode) -> Vec<u64> {
    r.holders
        .iter()
        .filter_map(|(id, held)| {
            (*id != tx && (m == LockMode::Exclusive || *held == LockMode::Exclusive)).then_some(*id)
        })
        .collect()
}
#[allow(clippy::too_many_arguments)]
fn grant(
    r: &mut Resource,
    tx: u64,
    m: LockMode,
    at: u64,
    hold: u64,
    scheduled: &mut BTreeMap<u64, Vec<(u64, String)>>,
    resource: &str,
    report: &mut Report,
) {
    r.holders.insert(tx, m);
    let until = at.saturating_add(hold.max(1));
    scheduled
        .entry(until)
        .or_default()
        .push((tx, resource.into()));
    report.events.push(event(
        at,
        "grant",
        Some(tx),
        Some(resource.into()),
        format!("{m:?}"),
    ));
}
fn drain(r: &mut Resource, now: u64, report: &mut Report, res: &str) {
    while let Some(q) = r.queue.front().cloned() {
        if !can_grant(r, q.tx, q.mode) {
            break;
        }
        r.queue.pop_front();
        *report.blocking_duration.entry(q.tx).or_default() += now.saturating_sub(q.since);
        r.holders.insert(q.tx, q.mode);
        report.events.push(event(
            now,
            "grant",
            Some(q.tx),
            Some(res.into()),
            format!("waited {} ticks", now.saturating_sub(q.since)),
        ));
    }
}
fn wait_graph(rs: &BTreeMap<String, Resource>) -> BTreeMap<u64, BTreeSet<u64>> {
    let mut g = BTreeMap::new();
    for r in rs.values() {
        for q in &r.queue {
            for b in blockers(r, q.tx, q.mode) {
                g.entry(q.tx).or_insert_with(BTreeSet::new).insert(b);
            }
        }
    }
    g
}
fn find_cycle(g: &BTreeMap<u64, BTreeSet<u64>>) -> Option<Vec<u64>> {
    fn visit(
        n: u64,
        g: &BTreeMap<u64, BTreeSet<u64>>,
        stack: &mut Vec<u64>,
        done: &mut BTreeSet<u64>,
    ) -> Option<Vec<u64>> {
        if let Some(i) = stack.iter().position(|x| *x == n) {
            let mut c = stack[i..].to_vec();
            c.push(n);
            return Some(c);
        }
        if done.contains(&n) {
            return None;
        }
        stack.push(n);
        for m in g.get(&n).into_iter().flatten() {
            if let Some(c) = visit(*m, g, stack, done) {
                return Some(c);
            }
        }
        stack.pop();
        done.insert(n);
        None
    }
    let mut done = BTreeSet::new();
    for n in g.keys() {
        if let Some(c) = visit(*n, g, &mut Vec::new(), &mut done) {
            return Some(c);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compatible_readers_and_conflicting_writer() {
        let w=Workload{fairness:Fairness::Fifo,..serde_json::from_str(r#"{"actions":[{"type":"begin","tx":1},{"type":"begin","tx":2},{"type":"begin","tx":3},{"type":"acquire","tx":1,"resource":"x","mode":"shared","hold":4},{"type":"acquire","tx":2,"resource":"x","mode":"shared","hold":4},{"type":"acquire","tx":3,"resource":"x","mode":"exclusive","at":1,"hold":1}]}"#).unwrap()};
        let r = w.simulate().unwrap();
        assert_eq!(r.conflicts["x"], 1);
        assert_eq!(r.blocking_duration.get(&3).copied().unwrap_or(0), 0);
    }
    #[test]
    fn detects_and_resolves_two_transaction_deadlock() {
        let w:Workload=serde_json::from_str(r#"{"victim_policy":"lowest_id","actions":[{"type":"begin","tx":1},{"type":"begin","tx":2},{"type":"acquire","tx":1,"resource":"a","mode":"exclusive","hold":20},{"type":"acquire","tx":2,"resource":"b","mode":"exclusive","hold":20},{"type":"acquire","tx":1,"resource":"b","mode":"exclusive","at":1},{"type":"acquire","tx":2,"resource":"a","mode":"exclusive","at":2}]}"#).unwrap();
        let r = w.simulate().unwrap();
        assert_eq!(r.deadlocks.len(), 1);
        assert_eq!(r.deadlocks[0].victim, 1);
    }
}
