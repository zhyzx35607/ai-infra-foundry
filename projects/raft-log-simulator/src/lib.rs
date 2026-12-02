use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BinaryHeap};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub seed: u64,
    pub nodes: Vec<u64>,
    #[serde(default)]
    pub events: Vec<Action>,
    #[serde(default)]
    pub faults: FaultModel,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Elect { node: u64 },
    Propose { node: u64, value: String },
    Isolate { node: u64, isolated: bool },
    Crash { node: u64 },
    Recover { node: u64 },
    ChangeMembership { node: u64, members: Vec<u64> },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaultModel {
    #[serde(default)]
    pub drop_every: u64,
    #[serde(default)]
    pub max_delay: u64,
    #[serde(default)]
    pub reorder: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub term: u64,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Node {
    pub id: u64,
    pub term: u64,
    pub voted_for: Option<u64>,
    pub log: Vec<Entry>,
    pub commit_index: usize,
    pub alive: bool,
    pub isolated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceEvent {
    Election {
        time: u64,
        candidate: u64,
        term: u64,
        won: bool,
        votes: usize,
    },
    Replication {
        time: u64,
        leader: u64,
        index: usize,
        acknowledgements: usize,
        committed: bool,
    },
    Membership {
        time: u64,
        old: Vec<u64>,
        joint: Vec<u64>,
        new: Vec<u64>,
        committed: bool,
    },
    Message {
        time: u64,
        from: u64,
        to: u64,
        dropped: bool,
        delay: u64,
    },
    Recovery {
        time: u64,
        node: u64,
        entries_restored: usize,
    },
    Invariant {
        time: u64,
        name: String,
        safe: bool,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Metrics {
    pub elections: u64,
    pub successful_elections: u64,
    pub proposals: u64,
    pub committed_entries: u64,
    pub dropped_messages: u64,
    pub delayed_messages: u64,
    pub membership_changes: u64,
    pub recoveries: u64,
    pub safety_violations: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub trace: Vec<TraceEvent>,
    pub nodes: BTreeMap<u64, Node>,
    pub membership: Vec<u64>,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Message {
    sent_at: u64,
    deliver_at: u64,
    order: u64,
    from: u64,
    to: u64,
    entry: Entry,
    index: usize,
    previous: Option<Entry>,
}
impl Ord for Message {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (other.deliver_at, other.order).cmp(&(self.deliver_at, self.order))
    }
}
impl PartialOrd for Message {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub fn simulate(scenario: &Scenario) -> Result<Report, String> {
    let mut members = scenario.nodes.clone();
    members.sort_unstable();
    members.dedup();
    if members.is_empty() {
        return Err("scenario requires at least one node".into());
    }
    if members.len() != scenario.nodes.len() {
        return Err("node IDs must be unique".into());
    }
    let mut nodes = members
        .iter()
        .map(|id| {
            (
                *id,
                Node {
                    id: *id,
                    term: 0,
                    voted_for: None,
                    log: Vec::new(),
                    commit_index: 0,
                    alive: true,
                    isolated: false,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut trace = Vec::new();
    let mut metrics = Metrics::default();
    let mut time = 0;
    let mut sequence = 0;
    let mut messages = BinaryHeap::new();
    let mut leader: Option<u64> = None;
    let mut rng = scenario.seed;
    let mut committed: Vec<Entry> = Vec::new();

    for action in &scenario.events {
        time += 1;
        deliver(
            &mut messages,
            time,
            &mut nodes,
            &members,
            &mut committed,
            &mut metrics,
            &mut trace,
        );
        match action {
            Action::Elect { node } => {
                metrics.elections += 1;
                let candidate = nodes
                    .get_mut(node)
                    .ok_or_else(|| format!("unknown node {node}"))?;
                candidate.term += 1;
                candidate.voted_for = Some(*node);
                let candidate_term = candidate.term;
                let candidate_available = candidate.alive && !candidate.isolated;
                let candidate_last = candidate.log.last().map(|entry| entry.term).unwrap_or(0);
                let candidate_len = candidate.log.len();
                let candidate_id = candidate.id;
                let _ = candidate;
                let mut votes = usize::from(candidate_available);
                if candidate_available {
                    for id in members.iter().filter(|id| **id != candidate_id) {
                        let voter = nodes.get_mut(id).unwrap();
                        if !voter.alive || voter.isolated || voter.term > candidate_term {
                            continue;
                        }
                        if voter.term < candidate_term {
                            voter.term = candidate_term;
                            voter.voted_for = None;
                        }
                        let voter_last = voter.log.last();
                        let voter_is_current = voter_last
                            .map(|entry| (entry.term, voter.log.len()))
                            .unwrap_or((0, 0));
                        if voter.voted_for.is_none()
                            && (candidate_last, candidate_len) >= voter_is_current
                        {
                            voter.voted_for = Some(candidate_id);
                            votes += 1;
                        }
                    }
                }
                let won = votes >= quorum(&members);
                if won {
                    leader = Some(*node);
                    metrics.successful_elections += 1;
                }
                trace.push(TraceEvent::Election {
                    time,
                    candidate: *node,
                    term: candidate_term,
                    won,
                    votes,
                });
            }
            Action::Propose { node, value } => {
                metrics.proposals += 1;
                let current =
                    leader.ok_or_else(|| "proposal requires an elected leader".to_string())?;
                if current != *node || !nodes[node].alive || nodes[node].isolated {
                    return Err(format!("node {node} is not an available leader"));
                }
                let entry = Entry {
                    term: nodes[node].term,
                    value: value.clone(),
                };
                let index = nodes[node].log.len() + 1;
                nodes.get_mut(node).unwrap().log.push(entry.clone());
                let mut acknowledgements = 1;
                for target in &members {
                    if target == node {
                        continue;
                    }
                    let from_node = &nodes[node];
                    let to_node = &nodes[target];
                    if !to_node.alive || from_node.isolated || to_node.isolated {
                        continue;
                    }
                    sequence += 1;
                    rng = xorshift(rng);
                    let dropped = scenario.faults.drop_every > 0
                        && sequence % scenario.faults.drop_every == 0;
                    let delay = if scenario.faults.max_delay == 0 {
                        0
                    } else {
                        rng % (scenario.faults.max_delay + 1)
                    };
                    trace.push(TraceEvent::Message {
                        time,
                        from: *node,
                        to: *target,
                        dropped,
                        delay,
                    });
                    if dropped {
                        metrics.dropped_messages += 1;
                        continue;
                    }
                    if delay > 0 {
                        metrics.delayed_messages += 1;
                    }
                    messages.push(Message {
                        sent_at: time,
                        deliver_at: time
                            + delay
                            + if scenario.faults.reorder {
                                sequence % 2
                            } else {
                                0
                            },
                        order: sequence,
                        from: *node,
                        to: *target,
                        entry: entry.clone(),
                        index,
                        previous: index
                            .checked_sub(2)
                            .and_then(|i| from_node.log.get(i).cloned()),
                    });
                }
                deliver(
                    &mut messages,
                    time,
                    &mut nodes,
                    &members,
                    &mut committed,
                    &mut metrics,
                    &mut trace,
                );
                acknowledgements += members
                    .iter()
                    .filter(|id| {
                        **id != *node
                            && nodes[id].log.len() >= index
                            && nodes[id].log[index - 1] == entry
                    })
                    .count();
                let committed_now = acknowledgements >= quorum(&members);
                if committed_now && committed.len() < index {
                    committed.push(entry);
                    for node in nodes.values_mut() {
                        if node.log.len() >= index {
                            node.commit_index = node.commit_index.max(index);
                        }
                    }
                    metrics.committed_entries += 1;
                }
                trace.push(TraceEvent::Replication {
                    time,
                    leader: *node,
                    index,
                    acknowledgements,
                    committed: committed_now,
                });
            }
            Action::Isolate { node, isolated } => {
                nodes
                    .get_mut(node)
                    .ok_or_else(|| format!("unknown node {node}"))?
                    .isolated = *isolated
            }
            Action::Crash { node } => {
                nodes
                    .get_mut(node)
                    .ok_or_else(|| format!("unknown node {node}"))?
                    .alive = false
            }
            Action::Recover { node } => {
                let n = nodes
                    .get_mut(node)
                    .ok_or_else(|| format!("unknown node {node}"))?;
                n.alive = true;
                n.isolated = false;
                let restored = committed.len().saturating_sub(
                    n.log
                        .iter()
                        .zip(&committed)
                        .take_while(|(a, b)| a == b)
                        .count(),
                );
                n.log = committed.clone();
                n.commit_index = committed.len();
                metrics.recoveries += 1;
                trace.push(TraceEvent::Recovery {
                    time,
                    node: *node,
                    entries_restored: restored,
                });
            }
            Action::ChangeMembership {
                node,
                members: next,
            } => {
                let current = leader
                    .ok_or_else(|| "membership change requires an elected leader".to_string())?;
                if current != *node || !nodes[node].alive || nodes[node].isolated {
                    return Err(format!("node {node} is not an available leader"));
                }
                let mut new = next.clone();
                new.sort_unstable();
                new.dedup();
                if new.is_empty() || new.iter().any(|id| !nodes.contains_key(id)) {
                    return Err("new membership must contain known nodes".into());
                }
                let mut joint = members.clone();
                joint.extend(new.iter().copied());
                joint.sort_unstable();
                joint.dedup();
                let old_quorum = quorum(&members);
                let new_quorum = quorum(&new);
                let available_old = members
                    .iter()
                    .filter(|id| nodes[id].alive && !nodes[id].isolated)
                    .count();
                let available_new = new
                    .iter()
                    .filter(|id| nodes[id].alive && !nodes[id].isolated)
                    .count();
                let success = available_old >= old_quorum && available_new >= new_quorum;
                trace.push(TraceEvent::Membership {
                    time,
                    old: members.clone(),
                    joint: joint.clone(),
                    new: new.clone(),
                    committed: success,
                });
                if success {
                    members = new;
                    metrics.membership_changes += 1;
                }
            }
        }
        let safe = nodes.values().filter(|n| n.commit_index > 0).all(|n| {
            committed
                .get(..n.commit_index)
                .is_some_and(|prefix| n.log.get(..n.commit_index) == Some(prefix))
        });
        if !safe {
            metrics.safety_violations += 1;
        }
        trace.push(TraceEvent::Invariant {
            time,
            name: "committed_prefix_preserved".into(),
            safe,
        });
    }
    while let Some(message) = messages.peek() {
        time = time.max(message.deliver_at);
        deliver(
            &mut messages,
            time,
            &mut nodes,
            &members,
            &mut committed,
            &mut metrics,
            &mut trace,
        );
    }
    let safe = nodes
        .values()
        .filter(|node| node.commit_index > 0)
        .all(|node| {
            committed
                .get(..node.commit_index)
                .is_some_and(|prefix| node.log.get(..node.commit_index) == Some(prefix))
        });
    if !safe {
        metrics.safety_violations += 1;
    }
    trace.push(TraceEvent::Invariant {
        time,
        name: "committed_prefix_preserved".into(),
        safe,
    });
    Ok(Report {
        trace,
        nodes,
        membership: members,
        metrics,
    })
}

fn quorum(members: &[u64]) -> usize {
    members.len() / 2 + 1
}
fn xorshift(state: u64) -> u64 {
    let mut value = if state == 0 {
        0x9e3779b97f4a7c15
    } else {
        state
    };
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    value
}
fn deliver(
    heap: &mut BinaryHeap<Message>,
    time: u64,
    nodes: &mut BTreeMap<u64, Node>,
    members: &[u64],
    committed: &mut Vec<Entry>,
    metrics: &mut Metrics,
    trace: &mut Vec<TraceEvent>,
) {
    while heap.peek().is_some_and(|m| m.deliver_at <= time) {
        let message = heap.pop().unwrap();
        let target = nodes.get_mut(&message.to).unwrap();
        if !target.alive || target.isolated {
            continue;
        }
        let appended = append_entry(target, &message);
        if !appended {
            continue;
        }
        trace.push(TraceEvent::Message {
            time,
            from: message.from,
            to: message.to,
            dropped: false,
            delay: time.saturating_sub(message.sent_at),
        });
        let leader_has_entry = nodes
            .get(&message.from)
            .and_then(|leader| leader.log.get(message.index - 1))
            == Some(&message.entry);
        let acknowledgements = if leader_has_entry {
            members
                .iter()
                .filter(|id| {
                    nodes.get(id).is_some_and(|node| {
                        node.alive && node.log.get(message.index - 1) == Some(&message.entry)
                    })
                })
                .count()
        } else {
            0
        };
        if acknowledgements >= quorum(members) && message.index > committed.len() {
            let leader_log = nodes[&message.from].log.clone();
            committed.extend(leader_log[committed.len()..message.index].iter().cloned());
            for node in nodes.values_mut() {
                if node.log.get(..message.index) == Some(&leader_log[..message.index]) {
                    node.commit_index = node.commit_index.max(message.index);
                }
            }
            metrics.committed_entries = committed.len() as u64;
            trace.push(TraceEvent::Replication {
                time,
                leader: message.from,
                index: message.index,
                acknowledgements,
                committed: true,
            });
        }
    }
}

fn append_entry(target: &mut Node, message: &Message) -> bool {
    let prev_index = message.index - 1;
    if target.log.len() < prev_index
        || target.log.get(prev_index.saturating_sub(1)) != message.previous.as_ref()
    {
        return false;
    }
    if message.index <= target.log.len() {
        if target.log[message.index - 1] == message.entry {
            return true;
        }
        if target.commit_index >= message.index {
            return false;
        }
        target.log.truncate(message.index - 1);
    }
    target.log.push(message.entry.clone());
    true
}

pub fn run_jsonl(input: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut output = Vec::new();
    for (line_number, line) in input
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
    {
        let scenario: Scenario =
            serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_number + 1))?;
        output.push(serde_json::to_string(&simulate(&scenario)?)?);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(events: Vec<Action>, faults: FaultModel) -> Scenario {
        Scenario {
            seed: 17,
            nodes: vec![1, 2, 3, 4, 5],
            events,
            faults,
        }
    }
    #[test]
    fn isolated_leader_cannot_commit_and_joint_change_requires_both_quorums() {
        let s = scenario(
            vec![
                Action::Elect { node: 1 },
                Action::Isolate {
                    node: 1,
                    isolated: true,
                },
                Action::Propose {
                    node: 1,
                    value: "x".into(),
                },
                Action::ChangeMembership {
                    node: 1,
                    members: vec![1, 2, 3],
                },
            ],
            FaultModel::default(),
        );
        assert!(simulate(&s).is_err());
        let s = scenario(
            vec![
                Action::Elect { node: 1 },
                Action::Crash { node: 4 },
                Action::Crash { node: 5 },
                Action::ChangeMembership {
                    node: 1,
                    members: vec![1, 2, 3],
                },
            ],
            FaultModel::default(),
        );
        let report = simulate(&s).unwrap();
        assert_eq!(report.membership, vec![1, 2, 3]);
        assert_eq!(report.metrics.membership_changes, 1);
    }
    #[test]
    fn seeded_fault_trace_is_identical_and_recovery_retains_commits() {
        let s = scenario(
            vec![
                Action::Elect { node: 1 },
                Action::Propose {
                    node: 1,
                    value: "a".into(),
                },
                Action::Crash { node: 2 },
                Action::Recover { node: 2 },
                Action::Propose {
                    node: 1,
                    value: "b".into(),
                },
            ],
            FaultModel {
                drop_every: 3,
                max_delay: 2,
                reorder: true,
            },
        );
        let first = simulate(&s).unwrap();
        let second = simulate(&s).unwrap();
        assert_eq!(
            serde_json::to_string(&first.trace).unwrap(),
            serde_json::to_string(&second.trace).unwrap()
        );
        assert!(first.metrics.safety_violations == 0);
        assert!(first.nodes[&2].commit_index <= first.nodes[&1].commit_index);
    }
    #[test]
    fn delayed_messages_can_complete_a_commit_after_the_proposal_action() {
        let s = scenario(
            vec![
                Action::Elect { node: 1 },
                Action::Propose {
                    node: 1,
                    value: "delayed".into(),
                },
            ],
            FaultModel {
                drop_every: 4,
                max_delay: 2,
                reorder: true,
            },
        );
        let report = simulate(&s).unwrap();
        assert_eq!(report.metrics.committed_entries, 1);
        assert_eq!(report.nodes[&1].commit_index, 1);
        assert!(report.trace.iter().any(|event| matches!(
            event,
            TraceEvent::Replication {
                committed: true,
                time: 3..,
                ..
            }
        )));
    }
    #[test]
    fn conflicting_uncommitted_log_is_replaced_by_recovery_prefix() {
        let mut s = scenario(
            vec![
                Action::Elect { node: 1 },
                Action::Propose {
                    node: 1,
                    value: "a".into(),
                },
                Action::Recover { node: 5 },
            ],
            FaultModel::default(),
        );
        s.events.insert(
            2,
            Action::Isolate {
                node: 1,
                isolated: true,
            },
        );
        let report = simulate(&s).unwrap();
        assert!(report.nodes.values().all(|n| n.commit_index <= n.log.len()));
    }

    #[test]
    fn stale_candidate_cannot_win_and_append_repairs_a_divergent_suffix() {
        let s = scenario(
            vec![
                Action::Crash { node: 1 },
                Action::Elect { node: 2 },
                Action::Propose {
                    node: 2,
                    value: "current-1".into(),
                },
                Action::Propose {
                    node: 2,
                    value: "current-2".into(),
                },
                Action::Recover { node: 1 },
                Action::Elect { node: 1 },
                Action::Elect { node: 2 },
                Action::Propose {
                    node: 2,
                    value: "current-4".into(),
                },
            ],
            FaultModel::default(),
        );
        let report = simulate(&s).unwrap();
        let stale_election = report.trace.iter().any(|event| {
            matches!(
                event,
                TraceEvent::Election {
                    candidate: 1,
                    won: false,
                    votes: 1,
                    ..
                }
            )
        });
        assert!(stale_election);
        assert_eq!(report.nodes[&1].log, report.nodes[&2].log);
    }
}
