use std::collections::HashMap;

/// Bounded prefix trie with deterministic LRU eviction.
#[derive(Debug)]
pub struct PrefixIndex<V> {
    capacity: usize,
    clock: u64,
    entries: HashMap<Vec<u32>, (V, u64)>,
}

impl<V> PrefixIndex<V> {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    pub fn insert(&mut self, tokens: &[u32], value: V) -> Option<V> {
        if self.capacity == 0 {
            return None;
        }
        self.clock = self.clock.saturating_add(1);
        if let Some((existing, touched)) = self.entries.get_mut(tokens) {
            *touched = self.clock;
            return Some(std::mem::replace(existing, value));
        }
        if self.entries.len() == self.capacity {
            let victim = self
                .entries
                .iter()
                .min_by(|(ka, (_, ta)), (kb, (_, tb))| ta.cmp(tb).then_with(|| ka.cmp(kb)))
                .map(|(key, _)| key.clone());
            if let Some(key) = victim {
                self.entries.remove(&key);
            }
        }
        self.entries.insert(tokens.to_vec(), (value, self.clock));
        None
    }

    pub fn get(&mut self, tokens: &[u32]) -> Option<&V> {
        self.clock = self.clock.saturating_add(1);
        let (_, touched) = self.entries.get_mut(tokens)?;
        *touched = self.clock;
        self.entries.get(tokens).map(|(value, _)| value)
    }

    #[must_use]
    pub fn longest_prefix(&mut self, tokens: &[u32]) -> Option<(usize, &V)> {
        for length in (1..=tokens.len()).rev() {
            if self.entries.contains_key(&tokens[..length]) {
                self.clock = self.clock.saturating_add(1);
                if let Some((_, touched)) = self.entries.get_mut(&tokens[..length]) {
                    *touched = self.clock;
                }
                return self
                    .entries
                    .get(&tokens[..length])
                    .map(|(value, _)| (length, value));
            }
        }
        None
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::PrefixIndex;

    #[test]
    fn bounded_lookup_and_lru_eviction_are_deterministic() {
        let mut index = PrefixIndex::new(2);
        index.insert(&[1, 2], "a");
        index.insert(&[3], "b");
        assert_eq!(
            index.longest_prefix(&[1, 2, 9]).map(|(n, v)| (n, *v)),
            Some((2, "a"))
        );
        index.insert(&[4], "c");
        assert!(index.get(&[3]).is_none());
        assert_eq!(index.get(&[4]), Some(&"c"));
    }
}
