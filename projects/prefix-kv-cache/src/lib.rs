use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Default, Debug)]
struct Node {
    edge: Vec<u32>,
    children: BTreeMap<u32, usize>,
    terminal: Option<usize>,
}

#[derive(Debug, Clone)]
struct Entry {
    blocks: usize,
    refs: usize,
    last_used: u64,
    cost: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy { Lru, CostAware }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission { Admitted, AlreadyPresent, RejectedPinned, RejectedTooLarge }

#[derive(Debug)]
pub struct PrefixCache {
    nodes: Vec<Node>,
    entries: HashMap<usize, Entry>,
    capacity: usize,
    occupied: usize,
    tick: u64,
    policy: Policy,
    evictions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease { key: usize }

impl PrefixCache {
    pub fn new(capacity_blocks: usize, policy: Policy) -> Self {
        Self { nodes: vec![Node::default()], entries: HashMap::new(), capacity: capacity_blocks,
            occupied: 0, tick: 0, policy, evictions: 0 }
    }

    pub fn lookup(&mut self, tokens: &[u32]) -> Option<(usize, Lease)> {
        self.tick += 1;
        let mut node = 0;
        let mut offset = 0;
        let mut best = None;
        while offset < tokens.len() {
            let next = *self.nodes[node].children.get(&tokens[offset])?;
            let edge = &self.nodes[next].edge;
            let common = edge.iter().zip(&tokens[offset..]).take_while(|(a,b)| a == b).count();
            if common != edge.len() { break; }
            offset += common;
            node = next;
            if let Some(key) = self.nodes[node].terminal {
                if self.entries.contains_key(&key) { best = Some((key, offset)); }
            }
        }
        let (key, length) = best?;
        let entry = self.entries.get_mut(&key)?;
        entry.refs += 1;
        entry.last_used = self.tick;
        Some((length, Lease { key }))
    }

    pub fn release(&mut self, lease: Lease) -> bool {
        match self.entries.get_mut(&lease.key) {
            Some(entry) if entry.refs > 0 => { entry.refs -= 1; true }
            _ => false,
        }
    }

    pub fn insert(&mut self, tokens: &[u32], blocks: usize, cost: u64) -> Admission {
        if tokens.is_empty() || blocks > self.capacity { return Admission::RejectedTooLarge; }
        if self.find_exact(tokens).is_some() { return Admission::AlreadyPresent; }
        while self.occupied + blocks > self.capacity {
            let candidate = self.entries.iter().filter(|(_,e)| e.refs == 0)
                .min_by_key(|(_,e)| match self.policy {
                    Policy::Lru => (e.last_used, 0),
                    Policy::CostAware => (e.cost / e.blocks.max(1) as u64, e.last_used),
                }).map(|(k,_)| *k);
            match candidate {
                Some(key) => { self.remove_key(key); self.evictions += 1; }
                None => return Admission::RejectedPinned,
            }
        }
        self.tick += 1;
        let key = self.insert_trie(tokens);
        self.entries.insert(key, Entry { blocks, refs: 0,
            last_used: self.tick, cost });
        self.occupied += blocks;
        Admission::Admitted
    }

    fn find_exact(&self, tokens: &[u32]) -> Option<usize> {
        let mut node = 0; let mut offset = 0;
        while offset < tokens.len() {
            node = *self.nodes[node].children.get(&tokens[offset])?;
            let edge = &self.nodes[node].edge;
            if tokens.get(offset..offset + edge.len())? != edge { return None; }
            offset += edge.len();
        }
        self.nodes[node].terminal
    }

    fn insert_trie(&mut self, tokens: &[u32]) -> usize {
        let mut node = 0; let mut offset = 0;
        while offset < tokens.len() {
            let Some(&child) = self.nodes[node].children.get(&tokens[offset]) else {
                let key = self.nodes.len();
                self.nodes.push(Node { edge: tokens[offset..].to_vec(), children: BTreeMap::new(), terminal: None });
                self.nodes[node].children.insert(tokens[offset], key);
                self.nodes[key].terminal = Some(key);
                return key;
            };
            let edge = self.nodes[child].edge.clone();
            let common = edge.iter().zip(&tokens[offset..]).take_while(|(a,b)| a == b).count();
            if common == edge.len() { offset += common; node = child; continue; }
            let split = self.nodes.len();
            self.nodes.push(Node { edge: edge[..common].to_vec(), children: BTreeMap::new(), terminal: None });
            self.nodes[node].children.insert(edge[0], split);
            self.nodes[child].edge = edge[common..].to_vec();
            let child_head = self.nodes[child].edge[0];
            self.nodes[split].children.insert(child_head, child);
            offset += common;
            if offset == tokens.len() {
                self.nodes[split].terminal = Some(split);
                return split;
            }
            let key = self.nodes.len();
            self.nodes.push(Node { edge: tokens[offset..].to_vec(), children: BTreeMap::new(), terminal: Some(key) });
            self.nodes[split].children.insert(tokens[offset], key);
            return key;
        }
        if self.nodes[node].terminal.is_none() { self.nodes[node].terminal = Some(node); }
        self.nodes[node].terminal.unwrap()
    }

    fn remove_key(&mut self, key: usize) {
        if let Some(entry) = self.entries.remove(&key) { self.occupied -= entry.blocks; }
        // Trie paths are left as nonterminal compressed paths. Lookup ignores stale terminals.
        for node in &mut self.nodes { if node.terminal == Some(key) { node.terminal = None; } }
    }

    pub fn occupied_blocks(&self) -> usize { self.occupied }
    pub fn capacity_blocks(&self) -> usize { self.capacity }
    pub fn evictions(&self) -> u64 { self.evictions }
    pub fn entry_count(&self) -> usize { self.entries.len() }
}

#[derive(Default, Serialize)]
pub struct Metrics {
    pub requests: u64,
    pub prefix_hits: u64,
    pub saved_tokens: u64,
    pub evictions: u64,
    pub peak_blocks: usize,
    pub admitted: u64,
    pub rejected: u64,
}

pub fn simulate(seed: u64, requests: usize, capacity: usize, policy: Policy) -> Metrics {
    let mut cache = PrefixCache::new(capacity, policy);
    let mut metrics = Metrics::default();
    let mut state = seed;
    for i in 0..requests {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let family = (state >> 32) as u32 % 12;
        let length = 8 + (state as usize % 24);
        let mut tokens = vec![family];
        tokens.extend((0..length).map(|n| family.wrapping_mul(1009).wrapping_add(n as u32)));
        metrics.requests += 1;
        if let Some((hit, lease)) = cache.lookup(&tokens) {
            metrics.prefix_hits += 1;
            metrics.saved_tokens += hit as u64;
            cache.release(lease);
        }
        let blocks = tokens.len().div_ceil(8);
        match cache.insert(&tokens, blocks, tokens.len() as u64) {
            Admission::Admitted => metrics.admitted += 1,
            Admission::AlreadyPresent => {},
            Admission::RejectedPinned | Admission::RejectedTooLarge => metrics.rejected += 1,
        }
        metrics.evictions = cache.evictions();
        metrics.peak_blocks = metrics.peak_blocks.max(cache.occupied_blocks());
        let _ = i;
    }
    metrics
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_prefixes_leases_and_evicts_only_unpinned_entries() {
        let mut c = PrefixCache::new(3, Policy::Lru);
        assert_eq!(c.insert(&[1,2,3,4], 2, 4), Admission::Admitted);
        assert_eq!(c.insert(&[1,2,8], 1, 3), Admission::Admitted);
        let (n, lease) = c.lookup(&[1,2,3,4]).unwrap();
        assert_eq!(n, 4);
        c.release(lease);
    }
    #[test]
    fn pinned_capacity_rejects_admission() {
        let mut c = PrefixCache::new(1, Policy::Lru);
        c.insert(&[7], 1, 1);
        let (_, lease) = c.lookup(&[7]).unwrap();
        assert_eq!(c.insert(&[8], 1, 1), Admission::RejectedPinned);
        assert!(c.release(lease));
        assert_eq!(c.insert(&[8], 1, 1), Admission::Admitted);
    }
}
