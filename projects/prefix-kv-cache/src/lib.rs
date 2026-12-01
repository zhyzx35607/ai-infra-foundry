use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Default, Debug)]
struct Node {
    edge: Vec<u32>,
    children: BTreeMap<u32, usize>,
    terminal: Option<u64>,
}

#[derive(Debug, Clone)]
struct Entry {
    tokens: Vec<u32>,
    blocks: usize,
    refs: usize,
    last_used: u64,
    cost: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Lru,
    CostAware,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admitted,
    AlreadyPresent,
    RejectedPinned,
    RejectedTooLarge,
}

#[derive(Debug)]
pub struct PrefixCache {
    nodes: Vec<Node>,
    entries: HashMap<u64, Entry>,
    capacity: usize,
    occupied: usize,
    tick: u64,
    next_id: u64,
    policy: Policy,
    evictions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    key: u64,
}

impl PrefixCache {
    pub fn new(capacity_blocks: usize, policy: Policy) -> Self {
        Self {
            nodes: vec![Node::default()],
            entries: HashMap::new(),
            capacity: capacity_blocks,
            occupied: 0,
            tick: 0,
            next_id: 0,
            policy,
            evictions: 0,
        }
    }

    pub fn lookup(&mut self, tokens: &[u32]) -> Option<(usize, Lease)> {
        self.tick = self.tick.saturating_add(1);
        let mut node = 0;
        let mut offset = 0;
        let mut best = None;
        while offset < tokens.len() {
            let Some(&next) = self.nodes[node].children.get(&tokens[offset]) else {
                break;
            };
            let edge = &self.nodes[next].edge;
            let common = edge.iter().zip(&tokens[offset..]).take_while(|(a, b)| a == b).count();
            if common != edge.len() {
                break;
            }
            offset += common;
            node = next;
            if let Some(key) = self.nodes[node].terminal {
                if self.entries.contains_key(&key) {
                    best = Some((key, offset));
                }
            }
        }
        let (key, length) = best?;
        let entry = self.entries.get_mut(&key)?;
        entry.refs = entry.refs.saturating_add(1);
        entry.last_used = self.tick;
        Some((length, Lease { key }))
    }

    pub fn release(&mut self, lease: Lease) -> bool {
        match self.entries.get_mut(&lease.key) {
            Some(entry) if entry.refs > 0 => {
                entry.refs -= 1;
                true
            }
            _ => false,
        }
    }

    pub fn insert(&mut self, tokens: &[u32], blocks: usize, cost: u64) -> Admission {
        if tokens.is_empty() || blocks > self.capacity {
            return Admission::RejectedTooLarge;
        }
        if self.find_exact(tokens).is_some() {
            return Admission::AlreadyPresent;
        }
        while self.occupied.saturating_add(blocks) > self.capacity {
            let candidate = self.entries.iter().filter(|(_, entry)| entry.refs == 0)
                .min_by_key(|(_, entry)| self.eviction_order(entry))
                .map(|(key, _)| *key);
            match candidate {
                Some(key) => {
                    self.remove_key(key);
                    self.evictions += 1;
                }
                None => return Admission::RejectedPinned,
            }
        }
        self.tick = self.tick.saturating_add(1);
        let key = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.insert_trie(tokens, key);
        self.entries.insert(key, Entry { tokens: tokens.to_vec(), blocks, refs: 0, last_used: self.tick, cost });
        self.occupied += blocks;
        Admission::Admitted
    }

    fn eviction_order(&self, entry: &Entry) -> (u128, u64) {
        match self.policy {
            Policy::Lru => (u128::from(entry.last_used), 0),
            Policy::CostAware => {
                // Compare saved work per block without lossy integer division.
                // Cost-aware ties fall back to the least recently used entry.
                (
                    u128::MAX - (u128::from(entry.cost) * 1_000_000 / entry.blocks.max(1) as u128),
                    entry.last_used,
                )
            }
        }
    }

    fn find_exact(&self, tokens: &[u32]) -> Option<u64> {
        let mut node = 0;
        let mut offset = 0;
        while offset < tokens.len() {
            node = *self.nodes[node].children.get(&tokens[offset])?;
            let edge = &self.nodes[node].edge;
            if tokens.get(offset..offset + edge.len())? != edge {
                return None;
            }
            offset += edge.len();
        }
        self.nodes[node].terminal
    }

    fn insert_trie(&mut self, tokens: &[u32], key: u64) {
        let mut node = 0;
        let mut offset = 0;
        while offset < tokens.len() {
            let Some(&child) = self.nodes[node].children.get(&tokens[offset]) else {
                let index = self.nodes.len();
                self.nodes.push(Node { edge: tokens[offset..].to_vec(), children: BTreeMap::new(), terminal: Some(key) });
                self.nodes[node].children.insert(tokens[offset], index);
                return;
            };
            let edge = self.nodes[child].edge.clone();
            let common = edge.iter().zip(&tokens[offset..]).take_while(|(a, b)| a == b).count();
            if common == edge.len() {
                offset += common;
                node = child;
                continue;
            }
            let split = self.nodes.len();
            self.nodes.push(Node { edge: edge[..common].to_vec(), children: BTreeMap::new(), terminal: None });
            self.nodes[node].children.insert(edge[0], split);
            self.nodes[child].edge = edge[common..].to_vec();
            let child_head = self.nodes[child].edge[0];
            self.nodes[split].children.insert(child_head, child);
            offset += common;
            if offset == tokens.len() {
                self.nodes[split].terminal = Some(key);
            } else {
                let index = self.nodes.len();
                self.nodes.push(Node { edge: tokens[offset..].to_vec(), children: BTreeMap::new(), terminal: Some(key) });
                self.nodes[split].children.insert(tokens[offset], index);
            }
            return;
        }
        self.nodes[node].terminal = Some(key);
    }

    fn remove_key(&mut self, key: u64) {
        if let Some(entry) = self.entries.remove(&key) {
            self.occupied -= entry.blocks;
        }
        self.rebuild_trie();
    }

    fn rebuild_trie(&mut self) {
        self.nodes.clear();
        self.nodes.push(Node::default());
        let entries: Vec<(u64, Vec<u32>)> = self.entries.iter().map(|(key, entry)| (*key, entry.tokens.clone())).collect();
        for (key, tokens) in entries {
            self.insert_trie(&tokens, key);
        }
    }

    pub fn occupied_blocks(&self) -> usize { self.occupied }
    pub fn capacity_blocks(&self) -> usize { self.capacity }
    pub fn evictions(&self) -> u64 { self.evictions }
    pub fn entry_count(&self) -> usize { self.entries.len() }
}

#[derive(Default, Serialize, Debug, PartialEq, Eq)]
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
    for _ in 0..requests {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let family = (state >> 32) as u32 % 12;
        let length = 8 + (state as usize % 24);
        let tokens: Vec<u32> = (0..=length).map(|n| family.wrapping_mul(1009).wrapping_add(n as u32)).collect();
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
    }
    metrics
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radix_splits_prefixes_and_removal_preserves_longer_entries() {
        let mut cache = PrefixCache::new(8, Policy::Lru);
        assert_eq!(cache.insert(&[1, 2, 3, 4], 2, 4), Admission::Admitted);
        assert_eq!(cache.insert(&[1, 2, 8], 1, 3), Admission::Admitted);
        let (length, lease) = cache.lookup(&[1, 2, 8]).unwrap();
        assert_eq!(length, 3);
        assert!(cache.release(lease));
        assert_eq!(cache.insert(&[9], 5, 1), Admission::Admitted);
        assert_eq!(cache.entry_count(), 3);
        assert_eq!(cache.lookup(&[1, 2, 3, 4]).unwrap().0, 4);
    }

    #[test]
    fn lookup_keeps_longest_hit_when_query_branches_away() {
        let mut cache = PrefixCache::new(8, Policy::Lru);
        assert_eq!(cache.insert(&[1, 2, 3], 1, 3), Admission::Admitted);
        assert_eq!(cache.insert(&[1, 2, 8], 1, 3), Admission::Admitted);
        let (length, lease) = cache.lookup(&[1, 2, 3, 99]).unwrap();
        assert_eq!(length, 3);
        assert!(cache.release(lease));
    }

    #[test]
    fn pinned_capacity_rejects_and_double_release_is_safe() {
        let mut cache = PrefixCache::new(1, Policy::Lru);
        assert_eq!(cache.insert(&[7], 1, 1), Admission::Admitted);
        let (_, lease) = cache.lookup(&[7]).unwrap();
        assert_eq!(cache.insert(&[8], 1, 1), Admission::RejectedPinned);
        assert!(cache.release(lease.clone()));
        assert!(!cache.release(lease));
        assert_eq!(cache.insert(&[8], 1, 1), Admission::Admitted);
        assert_eq!(cache.occupied_blocks(), 1);
    }

    #[test]
    fn simulation_is_deterministic_and_respects_capacity() {
        let first = simulate(42, 500, 12, Policy::CostAware);
        assert_eq!(first, simulate(42, 500, 12, Policy::CostAware));
        assert!(first.peak_blocks <= 12);
        assert!(first.prefix_hits > 0);
    }
}
