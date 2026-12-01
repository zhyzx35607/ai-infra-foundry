use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub id: String,
    pub kind: String,
    pub location: String,
    pub bytes: u64,
    pub generation: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Match {
    pub artifact: Artifact,
    pub depth: usize,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Stats {
    pub entries: usize,
    pub memory_bytes: usize,
    pub evictions: u64,
    pub invalidations: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error { EmptyPrefix, EmptyId, Oversized { required: usize, budget: usize } }
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::EmptyPrefix => f.write_str("prefix must contain at least one token"), Self::EmptyId => f.write_str("artifact id must not be empty"), Self::Oversized { required, budget } => write!(f, "entry requires {required} bytes but budget is {budget}") }
    }
}
impl std::error::Error for Error {}

#[derive(Default)]
struct Node { children: BTreeMap<u32, Node>, artifact: Option<Artifact> }
#[derive(Clone)]
struct Entry { tokens: Vec<u32>, cost: usize, last_used: u64 }
struct State { root: Node, entries: BTreeMap<String, Entry>, clock: u64, used: usize, evictions: u64, invalidations: u64 }
pub struct PrefixIndex { budget: usize, state: Mutex<State> }
impl PrefixIndex {
    pub fn new(budget_bytes: usize) -> Self { Self { budget: budget_bytes, state: Mutex::new(State { root: Node::default(), entries: BTreeMap::new(), clock: 0, used: 0, evictions: 0, invalidations: 0 }) } }
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|e| e.into_inner()) }
    fn cost(tokens: &[u32], a: &Artifact) -> usize { std::mem::size_of::<Artifact>() + a.id.len() + a.kind.len() + a.location.len() + std::mem::size_of_val(tokens) }
    fn detach(node: &mut Node, tokens: &[u32]) { if tokens.is_empty() { node.artifact = None; return; }
        if let Some(child) = node.children.get_mut(&tokens[0]) { Self::detach(child, &tokens[1..]); if child.artifact.is_none() && child.children.is_empty() { node.children.remove(&tokens[0]); } } }
    fn attach(node: &mut Node, tokens: &[u32], artifact: Artifact) { if tokens.is_empty() { node.artifact = Some(artifact); } else { Self::attach(node.children.entry(tokens[0]).or_default(), &tokens[1..], artifact); } }
    pub fn insert(&self, tokens: &[u32], artifact: Artifact) -> Result<(), Error> {
        if tokens.is_empty() { return Err(Error::EmptyPrefix); }
        if artifact.id.is_empty() { return Err(Error::EmptyId); }
        let cost = Self::cost(tokens, &artifact); if cost > self.budget { return Err(Error::Oversized { required: cost, budget: self.budget }); }
        let mut s = self.lock();
        if let Some(old) = s.entries.remove(&artifact.id) { s.used -= old.cost; Self::detach(&mut s.root, &old.tokens); }
        while s.used + cost > self.budget {
            let victim = s.entries.iter().min_by_key(|(id, e)| (e.last_used, (*id).clone())).map(|(id, _)| id.clone()).expect("used bytes correspond to entries");
            let old = s.entries.remove(&victim).expect("selected entry exists"); s.used -= old.cost; Self::detach(&mut s.root, &old.tokens); s.evictions += 1;
        }
        s.clock += 1; let tick = s.clock; Self::attach(&mut s.root, tokens, artifact.clone()); s.used += cost;
        s.entries.insert(artifact.id.clone(), Entry { tokens: tokens.to_vec(), cost, last_used: tick }); Ok(())
    }
    pub fn longest_prefix(&self, tokens: &[u32]) -> Option<Match> {
        let mut s = self.lock(); let mut node = &s.root; let mut best: Option<(String, Artifact, usize)> = None;
        for (i, token) in tokens.iter().enumerate() { let Some(next) = node.children.get(token) else { break }; node = next; if let Some(a) = &node.artifact { best = Some((a.id.clone(), a.clone(), i + 1)); } }
        if let Some((id, artifact, depth)) = best { s.clock += 1; let tick = s.clock; if let Some(e) = s.entries.get_mut(&id) { e.last_used = tick; } Some(Match { artifact, depth }) } else { None }
    }
    /// Invalidate all artifacts whose stored prefix begins with `prefix`. A shorter
    /// prefix removes descendants; an exact prefix removes only that artifact.
    pub fn invalidate(&self, prefix: &[u32]) -> usize {
        if prefix.is_empty() { return 0; } let mut s = self.lock(); let ids: Vec<_> = s.entries.iter().filter(|(_, e)| e.tokens.starts_with(prefix)).map(|(id, _)| id.clone()).collect();
        for id in &ids { if let Some(e) = s.entries.remove(id) { s.used -= e.cost; Self::detach(&mut s.root, &e.tokens); } } if !ids.is_empty() { s.invalidations += ids.len() as u64; } ids.len()
    }
    pub fn stats(&self) -> Stats { let s = self.lock(); Stats { entries: s.entries.len(), memory_bytes: s.used, evictions: s.evictions, invalidations: s.invalidations } }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn artifact(id: &str, generation: u64) -> Artifact { Artifact { id: id.into(), kind: "kv-prefix".into(), location: format!("segment/{id}"), bytes: 1024, generation } }
    #[test]
    fn longest_match_and_partial_invalidation_preserve_ancestors() {
        let i = PrefixIndex::new(4096); i.insert(&[1,2], artifact("short", 1)).unwrap(); i.insert(&[1,2,3], artifact("long", 2)).unwrap();
        assert_eq!(i.longest_prefix(&[1,2,3,4]).unwrap().depth, 3); assert_eq!(i.invalidate(&[1,2,3]), 1); assert_eq!(i.longest_prefix(&[1,2,3]).unwrap().artifact.id, "short");
    }
    #[test]
    fn deterministic_lru_eviction_and_oversize_rejection() {
        let a = artifact("a", 1); let b = artifact("b", 1); let cost = PrefixIndex::cost(&[1], &a); let i = PrefixIndex::new(cost * 2);
        i.insert(&[1], a).unwrap(); i.insert(&[2], b).unwrap(); i.longest_prefix(&[1]); i.insert(&[3], artifact("c", 1)).unwrap();
        assert!(i.longest_prefix(&[1]).is_some()); assert!(i.longest_prefix(&[2]).is_none()); assert_eq!(i.stats().evictions, 1);
        let mut huge = artifact("huge", 1); huge.location = "x".repeat(cost * 3);
        assert!(matches!(i.insert(&[4,5,6], huge), Err(Error::Oversized { .. })));
    }
}
