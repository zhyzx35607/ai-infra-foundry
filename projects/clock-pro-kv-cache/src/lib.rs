use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Hot,
    Cold,
    Test,
}

struct Entry<V> {
    value: Option<V>,
    weight: usize,
    state: State,
    referenced: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub hits: u64,
    pub misses: u64,
    pub admissions: u64,
    pub rejections: u64,
    pub evictions: u64,
}

struct Shard<K, V> {
    entries: HashMap<K, Entry<V>>,
    order: VecDeque<K>,
    used: usize,
    capacity: usize,
    hot: usize,
    ghost_limit: usize,
    target_hot: usize,
    metrics: Metrics,
}

impl<K: Eq + Hash + Clone, V> Shard<K, V> {
    fn new(capacity: usize, ghost_limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            used: 0,
            capacity,
            hot: 0,
            ghost_limit,
            target_hot: capacity / 2,
            metrics: Metrics::default(),
        }
    }
    fn remove_order(&mut self, key: &K) {
        if let Some(i) = self.order.iter().position(|k| k == key) {
            self.order.remove(i);
        }
    }
    fn trim_ghosts(&mut self) {
        while self
            .entries
            .values()
            .filter(|e| e.state == State::Test)
            .count()
            > self.ghost_limit
        {
            if let Some(key) = self
                .order
                .iter()
                .find(|k| self.entries.get(*k).is_some_and(|e| e.state == State::Test))
                .cloned()
            {
                self.entries.remove(&key);
                self.remove_order(&key);
            } else {
                break;
            }
        }
    }
    fn evict_one(&mut self) -> bool {
        let mut attempts = self.order.len().saturating_mul(3).max(1);
        while attempts > 0 {
            attempts -= 1;
            let Some(key) = self.order.pop_front() else {
                return false;
            };
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if entry.state == State::Test {
                self.order.push_back(key);
                continue;
            }
            if entry.referenced {
                entry.referenced = false;
                if entry.state == State::Cold {
                    entry.state = State::Hot;
                    self.hot += entry.weight;
                }
                self.order.push_back(key);
                continue;
            }
            if entry.state == State::Hot && self.hot > self.target_hot {
                entry.state = State::Cold;
                self.hot = self.hot.saturating_sub(entry.weight);
                self.order.push_back(key);
                continue;
            }
            let entry = self.entries.remove(&key).expect("entry remains present");
            self.used = self.used.saturating_sub(entry.weight);
            if entry.state == State::Hot {
                self.hot = self.hot.saturating_sub(entry.weight);
            }
            self.entries.insert(
                key.clone(),
                Entry {
                    value: None,
                    weight: 0,
                    state: State::Test,
                    referenced: false,
                },
            );
            self.order.push_back(key);
            self.metrics.evictions += 1;
            self.trim_ghosts();
            return true;
        }
        false
    }
    fn resize(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.target_hot = capacity / 2;
        while self.used > self.capacity {
            if !self.evict_one() {
                break;
            }
        }
        if capacity == 0 {
            self.entries.clear();
            self.order.clear();
            self.used = 0;
            self.hot = 0;
        }
        self.trim_ghosts();
    }
    fn put(&mut self, key: K, value: V, weight: usize) -> bool {
        if weight > self.capacity || weight == 0 {
            self.metrics.rejections += 1;
            return false;
        }
        let was_test = self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.state == State::Test);
        if let Some(old) = self.entries.remove(&key) {
            self.remove_order(&key);
            if old.value.is_some() {
                self.used = self.used.saturating_sub(old.weight);
                if old.state == State::Hot {
                    self.hot = self.hot.saturating_sub(old.weight);
                }
            }
        }
        let mut adjusted = weight;
        if was_test {
            self.target_hot = (self.target_hot + weight).min(self.capacity);
            adjusted = weight;
        }
        while self.used.saturating_add(adjusted) > self.capacity {
            if !self.evict_one() {
                self.metrics.rejections += 1;
                return false;
            }
        }
        let state = if was_test { State::Hot } else { State::Cold };
        if state == State::Hot {
            self.hot += adjusted;
        }
        self.used += adjusted;
        self.entries.insert(
            key.clone(),
            Entry {
                value: Some(value),
                weight: adjusted,
                state,
                referenced: true,
            },
        );
        self.order.push_back(key);
        self.metrics.admissions += 1;
        true
    }
    fn get(&mut self, key: &K) -> Option<&V> {
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.value.is_some() {
                entry.referenced = true;
                self.metrics.hits += 1;
                return entry.value.as_ref();
            }
        }
        self.metrics.misses += 1;
        None
    }
    fn remove(&mut self, key: &K) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        self.remove_order(key);
        if entry.value.is_some() {
            self.used = self.used.saturating_sub(entry.weight);
            if entry.state == State::Hot {
                self.hot = self.hot.saturating_sub(entry.weight);
            }
        }
        true
    }
}

pub struct Cache<K, V> {
    shards: Vec<Mutex<Shard<K, V>>>,
    ghost_limit: usize,
}
impl<K: Eq + Hash + Clone, V> Cache<K, V> {
    pub fn new(shards: usize, capacity: usize, ghost_limit: usize) -> Self {
        let count = shards.max(1);
        let base = capacity / count;
        let remainder = capacity % count;
        Self {
            shards: (0..count)
                .map(|i| {
                    Mutex::new(Shard::new(
                        base + usize::from(i < remainder),
                        ghost_limit / count + usize::from(i < ghost_limit % count),
                    ))
                })
                .collect(),
            ghost_limit,
        }
    }
    fn shard_index(&self, key: &K) -> usize {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        (h.finish() as usize) % self.shards.len()
    }
    fn lock(&self, key: &K) -> MutexGuard<'_, Shard<K, V>> {
        self.shards[self.shard_index(key)]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
    pub fn put(&self, key: K, value: V, weight: usize) -> bool {
        self.lock(&key).put(key, value, weight)
    }
    pub fn get(&self, key: &K) -> Option<V>
    where
        V: Clone,
    {
        self.lock(key).get(key).cloned()
    }
    pub fn remove(&self, key: &K) -> bool {
        self.lock(key).remove(key)
    }
    pub fn resize(&self, capacity: usize) {
        let n = self.shards.len();
        let base = capacity / n;
        let rem = capacity % n;
        for (i, shard) in self.shards.iter().enumerate() {
            shard
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .resize(base + usize::from(i < rem));
        }
    }
    pub fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|s| {
                s.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entries
                    .values()
                    .filter(|e| e.value.is_some())
                    .count()
            })
            .sum()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn used(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).used)
            .sum()
    }
    pub fn ghost_count(&self) -> usize {
        self.shards
            .iter()
            .map(|s| {
                s.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entries
                    .values()
                    .filter(|e| e.state == State::Test)
                    .count()
            })
            .sum()
    }
    pub fn ghost_limit(&self) -> usize {
        self.ghost_limit
    }
    pub fn metrics(&self) -> Metrics {
        self.shards
            .iter()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).metrics)
            .fold(Metrics::default(), |mut a, b| {
                a.hits += b.hits;
                a.misses += b.misses;
                a.admissions += b.admissions;
                a.rejections += b.rejections;
                a.evictions += b.evictions;
                a
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission_eviction_ghost_and_resize_are_bounded() {
        let c = Cache::new(1, 2, 1);
        assert!(c.put("a", 1, 1));
        assert!(c.put("b", 2, 1));
        assert!(c.put("c", 3, 1));
        assert_eq!(c.used(), 2);
        assert!(c.ghost_count() <= 1);
        assert!(!c.put("huge", 4, 3));
        c.resize(1);
        assert!(c.used() <= 1);
        c.resize(0);
        assert_eq!(c.len(), 0);
    }
    #[test]
    fn ghost_hit_admits_as_hot_and_remove_works() {
        let c = Cache::new(1, 1, 4);
        c.put("a", 1, 1);
        c.put("b", 2, 1);
        c.put("a", 3, 1);
        assert_eq!(c.get(&"a"), Some(3));
        assert!(c.remove(&"a"));
        assert_eq!(c.get(&"a"), None);
    }
}
