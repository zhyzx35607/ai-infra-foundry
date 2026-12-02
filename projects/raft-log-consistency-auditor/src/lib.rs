//! Bounded offline analysis of Raft log snapshots.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_NODES: usize = 256;
pub const MAX_ENTRIES_PER_NODE: usize = 1_000_000;
pub const MAX_INDEX: u64 = 1_000_000_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Snapshot {
    pub index: u64,
    pub term: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub index: u64,
    pub term: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct NodeLog {
    pub id: String,
    pub commit_index: u64,
    pub snapshot: Snapshot,
    pub entries: Vec<Entry>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Input {
    pub version: u32,
    pub nodes: Vec<NodeLog>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    ImpossibleState,
    ConflictingTerms,
    MissingPrefix,
    StaleSnapshot,
    DivergentSuffix,
    IncompleteEvidence,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    pub nodes: Vec<String>,
    pub index: Option<u64>,
    pub evidence: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Replicate,
    Truncate,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Action {
    pub node: String,
    pub kind: ActionKind,
    pub from_index: u64,
    pub to_index: u64,
    pub evidence: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub version: u32,
    pub status: String,
    pub safe_committed_index: u64,
    pub findings: Vec<Finding>,
    pub actions: Vec<Action>,
    pub invariant_errors: Vec<String>,
}

fn last_index(n: &NodeLog) -> u64 {
    n.entries.last().map_or(n.snapshot.index, |e| e.index)
}
fn entry_at(n: &NodeLog, i: u64) -> Option<u64> {
    if i == n.snapshot.index {
        return Some(n.snapshot.term);
    }
    n.entries.iter().find(|e| e.index == i).map(|e| e.term)
}

/// Validate the bounded v1 schema and basic local Raft invariants.
pub fn validate(input: &Input) -> Result<(), String> {
    if input.version != 1 {
        return Err(format!("unsupported input version {}", input.version));
    }
    if input.nodes.is_empty() || input.nodes.len() > MAX_NODES {
        return Err(format!("node count must be 1..={MAX_NODES}"));
    }
    let mut ids = BTreeSet::new();
    for n in &input.nodes {
        if n.id.is_empty()
            || n.id.len() > 128
            || !n
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(format!("invalid node id {:?}", n.id));
        }
        if !ids.insert(&n.id) {
            return Err(format!("duplicate node id {}", n.id));
        }
        if n.snapshot.index > MAX_INDEX || n.commit_index > MAX_INDEX {
            return Err(format!("node {} index exceeds limit", n.id));
        }
        if n.snapshot.index == 0 && n.snapshot.term != 0 {
            return Err(format!(
                "node {} has a nonzero term at the empty snapshot",
                n.id
            ));
        }
        if n.entries.len() > MAX_ENTRIES_PER_NODE {
            return Err(format!("node {} has too many entries", n.id));
        }
        if n.commit_index < n.snapshot.index {
            return Err(format!(
                "node {} commit index precedes its compacted snapshot",
                n.id
            ));
        }
        if !n.entries.is_empty() && n.entries[0].index != n.snapshot.index.saturating_add(1) {
            return Err(format!(
                "node {} log does not begin immediately after snapshot",
                n.id
            ));
        }
        let mut prev_i = n.snapshot.index;
        let mut prev_t = n.snapshot.term;
        for e in &n.entries {
            if e.index != prev_i.saturating_add(1) || e.index > MAX_INDEX {
                return Err(format!(
                    "node {} has a log gap or invalid index at {}",
                    n.id, e.index
                ));
            }
            if e.term == 0 || e.term < prev_t {
                return Err(format!(
                    "node {} has an invalid/decreasing term at {}",
                    n.id, e.index
                ));
            }
            prev_i = e.index;
            prev_t = e.term;
        }
    }
    Ok(())
}

/// Compare all available index/term evidence, then plan only safe actions.
pub fn audit(input: &Input) -> Result<Report, String> {
    validate(input)?;
    let mut nodes = input.nodes.clone();
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    let highest_commit = nodes.iter().map(|n| n.commit_index).max().unwrap_or(0);
    let all_commits = nodes.iter().map(|n| n.commit_index).min().unwrap_or(0);
    let mut findings = Vec::new();
    // A snapshot after another node's committed index hides term evidence needed to prove a common prefix.
    for n in &nodes {
        if n.snapshot.index > all_commits {
            findings.push(Finding { kind: FindingKind::StaleSnapshot, nodes: vec![n.id.clone()], index: Some(n.snapshot.index), evidence: format!("snapshot at {} is beyond minimum reported commit index {all_commits}; earlier terms are unavailable", n.snapshot.index) });
        }
    }
    let min_start = nodes.iter().map(|n| n.snapshot.index).max().unwrap_or(0);
    let max_end = nodes.iter().map(last_index).max().unwrap_or(0);
    let mut conflict = None;
    for i in min_start.saturating_add(1)..=max_end {
        let observed: Vec<_> = nodes
            .iter()
            .filter_map(|n| entry_at(n, i).map(|t| (n.id.as_str(), t)))
            .collect();
        let terms: BTreeSet<_> = observed.iter().map(|x| x.1).collect();
        if terms.len() > 1 {
            conflict = Some((i, observed));
            break;
        }
    }
    if let Some((i, observed)) = &conflict {
        let mut groups: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        for (id, t) in observed {
            groups.entry(*t).or_default().push((*id).to_owned());
        }
        for (term, mut members) in groups {
            members.sort();
            findings.push(Finding {
                kind: FindingKind::ConflictingTerms,
                nodes: members,
                index: Some(*i),
                evidence: format!(
                    "index {i} has term {term} in this group; observed term groups disagree"
                ),
            });
        }
    }
    for n in &nodes {
        if last_index(n) < max_end {
            findings.push(Finding {
                kind: FindingKind::MissingPrefix,
                nodes: vec![n.id.clone()],
                index: Some(last_index(n) + 1),
                evidence: format!(
                    "node ends at {}; another node provides entries through {max_end}",
                    last_index(n)
                ),
            });
        }
    }
    if conflict.is_none() {
        for n in &nodes {
            if n.entries.iter().any(|e| e.index > all_commits) {
                let first_uncommitted = n
                    .entries
                    .iter()
                    .find(|e| e.index > all_commits)
                    .map_or(all_commits + 1, |e| e.index);
                if first_uncommitted <= last_index(n) {
                    findings.push(Finding {kind:FindingKind::DivergentSuffix,nodes:vec![n.id.clone()],index:Some(first_uncommitted),evidence:format!("uncommitted suffix begins at {first_uncommitted}; common known prefix is bounded by minimum commit {all_commits}")});
                }
            }
        }
    }
    // Highest safe prefix requires term agreement from every node at every index.
    let mut safe = 0;
    let upto = all_commits.min(max_end);
    for i in 1..=upto {
        let terms: Vec<_> = nodes.iter().filter_map(|n| entry_at(n, i)).collect();
        if terms.len() != nodes.len() || terms.iter().any(|t| *t != terms[0]) {
            break;
        }
        safe = i;
    }
    if safe < all_commits {
        findings.push(Finding {kind:FindingKind::IncompleteEvidence,nodes:nodes.iter().map(|n|n.id.clone()).collect(),index:Some(safe+1),evidence:format!("only common prefix through {safe} is proven; reported commit reaches {all_commits}, so no mutation is safe")});
    }
    // Conservative normalization: truncate only suffix entries strictly above every reported commit,
    // and only if there is a term conflict; never invent a winner from local length.
    let mut actions = Vec::new();
    if conflict.is_some() {
        let conflict_i = conflict.as_ref().map_or(u64::MAX, |c| c.0);
        for n in &nodes {
            if last_index(n) >= conflict_i {
                // The first removed index must be above every commit index.
                let first_removed = conflict_i.max(highest_commit.saturating_add(1));
                if first_removed > last_index(n) {
                    continue;
                }
                actions.push(Action{node:n.id.clone(),kind:ActionKind::Truncate,from_index:first_removed,to_index:last_index(n),evidence:format!("conflicting terms begin at {conflict_i}; truncation removes suffix from {first_removed}, above all reported commit indices (max {highest_commit}) and preserves proven prefix {safe}")});
            }
        }
    }
    // Fill clean shorter logs only through an unambiguous observed common source prefix.
    if conflict.is_none() {
        let source = nodes.iter().max_by_key(|n| last_index(n));
        if let Some(source) = source {
            for n in &nodes {
                if last_index(n) < last_index(source) {
                    actions.push(Action{node:n.id.clone(),kind:ActionKind::Replicate,from_index:last_index(n)+1,to_index:last_index(source),evidence:format!("source {} has an agreeing observed prefix through {}; local log ends at {}",source.id,last_index(source),last_index(n))});
                }
            }
        }
    }
    actions.sort_by(|a, b| (&a.node, a.from_index).cmp(&(&b.node, b.from_index)));
    let mut report = Report {
        version: 1,
        status: if findings
            .iter()
            .any(|f| matches!(f.kind, FindingKind::IncompleteEvidence))
        {
            "blocked".into()
        } else {
            "analyzed".into()
        },
        safe_committed_index: safe,
        findings,
        actions,
        invariant_errors: Vec::new(),
    };
    report.invariant_errors = check_invariants(input, &report);
    if !report.invariant_errors.is_empty() {
        report.status = "blocked".into();
        report.actions.clear();
    }
    Ok(report)
}

pub fn check_invariants(input: &Input, report: &Report) -> Vec<String> {
    let commits: Vec<_> = input.nodes.iter().map(|n| n.commit_index).collect();
    let mut errors = Vec::new();
    for a in &report.actions {
        if a.kind == ActionKind::Truncate && commits.iter().any(|c| a.from_index <= *c) {
            errors.push(format!(
                "unsafe truncation on {} at {} touches a reported committed index",
                a.node, a.from_index
            ));
        }
        if a.from_index > a.to_index {
            errors.push(format!("invalid action range on {}", a.node));
        }
    }
    errors
}

/// Parse JSON with a byte cap before allocating the document.
pub fn parse_bounded(bytes: &[u8]) -> Result<Input, String> {
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    if bytes.len() > MAX_BYTES {
        return Err(format!("input exceeds {MAX_BYTES} byte limit"));
    }
    let input: Input = serde_json::from_slice(bytes).map_err(|e| format!("invalid input: {e}"))?;
    validate(&input)?;
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str, commit: u64, terms: &[(u64, u64)]) -> NodeLog {
        NodeLog {
            id: id.into(),
            commit_index: commit,
            snapshot: Snapshot { index: 0, term: 0 },
            entries: terms
                .iter()
                .map(|(index, term)| Entry {
                    index: *index,
                    term: *term,
                })
                .collect(),
        }
    }
    #[test]
    fn safe_divergence_repairs_only_uncommitted_conflict() {
        let input = Input {
            version: 1,
            nodes: vec![
                node("a", 1, &[(1, 1), (2, 2), (3, 2)]),
                node("b", 1, &[(1, 1), (2, 2), (3, 3)]),
            ],
        };
        let r = audit(&input).unwrap();
        assert_eq!(r.safe_committed_index, 1);
        assert!(r.invariant_errors.is_empty());
        assert!(r
            .actions
            .iter()
            .all(|a| a.kind != ActionKind::Truncate || a.from_index > 1));
    }
    #[test]
    fn unsafe_commit_conflict_is_never_truncated() {
        let input = Input {
            version: 1,
            nodes: vec![
                node("a", 3, &[(1, 1), (2, 1), (3, 2)]),
                node("b", 3, &[(1, 1), (2, 1), (3, 3)]),
            ],
        };
        let r = audit(&input).unwrap();
        assert!(r.actions.iter().all(|a| a.kind != ActionKind::Truncate));
        assert!(r
            .findings
            .iter()
            .any(|f| f.kind == FindingKind::IncompleteEvidence));
    }
    #[test]
    fn rejects_gaps_and_commit_before_snapshot() {
        let mut input = Input {
            version: 1,
            nodes: vec![node("a", 0, &[(2, 1)])],
        };
        assert!(validate(&input).is_err());
        input.nodes[0].entries.clear();
        input.nodes[0].snapshot.index = 2;
        assert!(validate(&input).is_err());
    }
}
