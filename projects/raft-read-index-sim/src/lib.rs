use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 31;
const MAX_EVENTS: usize = 10_000;
const MAX_TIME: u64 = 1_000_000;

#[derive(Clone, Debug, Deserialize)]
pub struct Scenario {
    pub nodes: Vec<NodeId>,
    pub events: Vec<Event>,
}

pub type NodeId = u16;

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Elect { at: u64, node: NodeId, term: u64 },
    Commit { at: u64, node: NodeId, index: u64 },
    Read { at: u64, id: String, node: NodeId, timeout: u64 },
    Ack { at: u64, read_id: String, node: NodeId, term: u64 },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Safe,
    Timeout,
    LeadershipChanged,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReadEvidence {
    pub read_id: String,
    pub requested_at: u64,
    pub completed_at: u64,
    pub outcome: Outcome,
    pub leader: NodeId,
    pub term: u64,
    pub confirmation_term: u64,
    pub required_quorum: usize,
    pub acknowledgements: Vec<NodeId>,
    pub commit_index_at_request: u64,
    pub safe: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub reads: Vec<ReadEvidence>,
}

#[derive(Clone)]
struct PendingRead {
    id: String,
    started: u64,
    deadline: u64,
    leader: NodeId,
    term: u64,
    quorum: usize,
    acks: BTreeSet<NodeId>,
    commit_index: u64,
}

pub fn simulate(scenario: &Scenario) -> Result<Report, String> {
    if scenario.nodes.is_empty() || scenario.nodes.len() > MAX_NODES {
        return Err(format!("node count must be between 1 and {MAX_NODES}"));
    }
    if scenario.nodes.iter().copied().collect::<BTreeSet<_>>().len() != scenario.nodes.len() {
        return Err("node IDs must be unique".into());
    }
    if scenario.events.len() > MAX_EVENTS {
        return Err(format!("event count exceeds {MAX_EVENTS}"));
    }
    let members = scenario.nodes.iter().copied().collect::<BTreeSet<_>>();
    let quorum = members.len() / 2 + 1;
    let mut events = scenario.events.iter().enumerate().collect::<Vec<_>>();
    events.sort_by_key(|(order, event)| (event.at(), *order));
    let mut current: Option<(NodeId, u64)> = None;
    let mut commits = BTreeMap::<NodeId, u64>::new();
    let mut pending = BTreeMap::<String, PendingRead>::new();
    let mut reads = Vec::new();
    let mut last_at = 0;

    for (_, event) in events {
        let at = event.at();
        if at > MAX_TIME {
            return Err(format!("event time exceeds {MAX_TIME}"));
        }
        last_at = at;
        match event {
            Event::Elect { node, term, .. } => {
                check_node(*node, &members)?;
                if current.is_some_and(|(_, old_term)| *term < old_term) {
                    continue;
                }
                if let Some((old_leader, old_term)) = current {
                    if old_leader != *node || old_term != *term {
                        finish_leadership_change(at, &mut pending, &mut reads);
                    }
                }
                current = Some((*node, *term));
                expire_reads(at, &mut pending, &mut reads);
            }
            Event::Commit { node, index, .. } => {
                check_node(*node, &members)?;
                let current_index = commits.entry(*node).or_default();
                *current_index = (*current_index).max(*index);
                expire_reads(at, &mut pending, &mut reads);
            }
            Event::Read { id, node, timeout, .. } => {
                check_node(*node, &members)?;
                if id.is_empty() || pending.contains_key(id) || reads.iter().any(|r: &ReadEvidence| r.read_id == *id) {
                    return Err(format!("read ID must be nonempty and unique: {id}"));
                }
                let Some((leader, term)) = current else {
                    reads.push(failed_evidence(id, at, *node, 0, quorum, commits.get(node).copied().unwrap_or(0), "no elected leader"));
                    continue;
                };
                if leader != *node {
                    reads.push(failed_evidence(id, at, leader, term, quorum, commits.get(&leader).copied().unwrap_or(0), "read requester is not the leader"));
                    continue;
                }
                let deadline = at.checked_add(*timeout).ok_or_else(|| "read deadline overflows virtual time".to_string())?;
                pending.insert(id.clone(), PendingRead {
                    id: id.clone(), started: at, deadline, leader, term, quorum,
                    acks: BTreeSet::from([leader]), commit_index: commits.get(&leader).copied().unwrap_or(0),
                });
                complete_ready(at, &mut pending, &mut reads);
                expire_reads(at, &mut pending, &mut reads);
            }
            Event::Ack { read_id, node, term, .. } => {
                check_node(*node, &members)?;
                if let Some(read) = pending.get_mut(read_id) {
                    if *term == read.term && current == Some((read.leader, read.term)) {
                        read.acks.insert(*node);
                    }
                }
                complete_ready(at, &mut pending, &mut reads);
                expire_reads(at, &mut pending, &mut reads);
            }
        }
    }
    let completion_time = pending.values().map(|r| r.deadline).max().unwrap_or(last_at);
    expire_reads(completion_time, &mut pending, &mut reads);
    reads.sort_by_key(|r| (r.requested_at, r.read_id.clone()));
    Ok(Report { reads })
}

impl Event {
    fn at(&self) -> u64 {
        match self {
            Self::Elect { at, .. } | Self::Commit { at, .. } | Self::Read { at, .. } | Self::Ack { at, .. } => *at,
        }
    }
}

fn check_node(node: NodeId, members: &BTreeSet<NodeId>) -> Result<(), String> {
    if members.contains(&node) { Ok(()) } else { Err(format!("unknown node {node}")) }
}

fn expire_reads(at: u64, pending: &mut BTreeMap<String, PendingRead>, reads: &mut Vec<ReadEvidence>) {
    let expired = pending.values().filter(|r| at >= r.deadline).map(|r| r.id.clone()).collect::<Vec<_>>();
    for id in expired {
        let read = pending.remove(&id).unwrap();
        let deadline = read.deadline;
        reads.push(evidence(read, deadline, Outcome::Timeout, false, "confirmation quorum was not reached before deadline"));
    }
}

fn finish_leadership_change(at: u64, pending: &mut BTreeMap<String, PendingRead>, reads: &mut Vec<ReadEvidence>) {
    let ids = pending.keys().cloned().collect::<Vec<_>>();
    for id in ids {
        let read = pending.remove(&id).unwrap();
        reads.push(evidence(read, at, Outcome::LeadershipChanged, false, "leader or term changed before confirmation completed"));
    }
}

fn complete_ready(at: u64, pending: &mut BTreeMap<String, PendingRead>, reads: &mut Vec<ReadEvidence>) {
    let ready = pending.values().filter(|r| r.acks.len() >= r.quorum).map(|r| r.id.clone()).collect::<Vec<_>>();
    for id in ready {
        let read = pending.remove(&id).unwrap();
        let safe = read.term > 0 && read.commit_index > 0;
        let reason = if read.term == 0 { "term zero cannot establish a current-term read barrier" } else if read.commit_index == 0 { "leader has no committed index at request time" } else { "current-term quorum confirmed and committed index is available" };
        reads.push(evidence(read, at, Outcome::Safe, safe, reason));
    }
}

fn evidence(read: PendingRead, at: u64, outcome: Outcome, safe: bool, reason: &str) -> ReadEvidence {
    ReadEvidence {
        read_id: read.id, requested_at: read.started, completed_at: at, outcome,
        leader: read.leader, term: read.term, confirmation_term: read.term,
        required_quorum: read.quorum, acknowledgements: read.acks.into_iter().collect(),
        commit_index_at_request: read.commit_index, safe, reason: reason.into(),
    }
}

fn failed_evidence(id: &str, at: u64, leader: NodeId, term: u64, quorum: usize, commit_index: u64, reason: &str) -> ReadEvidence {
    ReadEvidence { read_id: id.into(), requested_at: at, completed_at: at, outcome: Outcome::LeadershipChanged, leader, term,
        confirmation_term: term, required_quorum: quorum, acknowledgements: Vec::new(),
        commit_index_at_request: commit_index, safe: false, reason: reason.into() }
}

pub fn run_jsonl(input: &str) -> Result<Vec<String>, String> {
    let mut output = Vec::new();
    for (line_number, line) in input.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        let scenario: Scenario = serde_json::from_str(line).map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let report = simulate(&scenario).map_err(|error| format!("line {}: {error}", line_number + 1))?;
        output.push(serde_json::to_string(&report).map_err(|error| error.to_string())?);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario(events: Vec<Event>) -> Scenario { Scenario { nodes: vec![1, 2, 3], events } }

    #[test]
    fn current_term_quorum_and_commit_complete_safely() {
        let report = simulate(&scenario(vec![
            Event::Elect { at: 0, node: 1, term: 4 }, Event::Commit { at: 1, node: 1, index: 7 },
            Event::Read { at: 2, id: "r".into(), node: 1, timeout: 5 }, Event::Ack { at: 3, read_id: "r".into(), node: 2, term: 4 },
        ])).unwrap();
        assert!(report.reads[0].safe);
        assert_eq!(report.reads[0].acknowledgements, vec![1, 2]);
    }

    #[test]
    fn stale_ack_and_quorum_loss_timeout() {
        let report = simulate(&scenario(vec![
            Event::Elect { at: 0, node: 1, term: 4 }, Event::Commit { at: 1, node: 1, index: 1 },
            Event::Read { at: 2, id: "r".into(), node: 1, timeout: 5 }, Event::Ack { at: 3, read_id: "r".into(), node: 2, term: 3 },
        ])).unwrap();
        assert!(!report.reads[0].safe);
        assert!(matches!(report.reads[0].outcome, Outcome::Timeout));
    }

    #[test]
    fn leader_replacement_fails_pending_read() {
        let report = simulate(&scenario(vec![
            Event::Elect { at: 0, node: 1, term: 1 }, Event::Commit { at: 1, node: 1, index: 1 },
            Event::Read { at: 2, id: "r".into(), node: 1, timeout: 9 }, Event::Elect { at: 3, node: 2, term: 2 },
        ])).unwrap();
        assert!(matches!(report.reads[0].outcome, Outcome::LeadershipChanged));
        assert!(!report.reads[0].safe);
    }

    #[test]
    fn acknowledgement_at_deadline_counts_and_commit_is_captured_at_request() {
        let report = simulate(&scenario(vec![
            Event::Elect { at: 0, node: 1, term: 1 },
            Event::Read { at: 2, id: "r".into(), node: 1, timeout: 2 },
            Event::Commit { at: 2, node: 1, index: 9 },
            Event::Ack { at: 4, read_id: "r".into(), node: 2, term: 1 },
        ])).unwrap();
        assert_eq!(report.reads[0].commit_index_at_request, 0);
        assert!(!report.reads[0].safe);
        assert_eq!(report.reads[0].completed_at, 4);
    }
}
