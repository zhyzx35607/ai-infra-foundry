use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllocError {
    DuplicateSequence(String),
    UnknownSequence(String),
    CapacityExceeded { requested: usize, available: usize },
    InvalidPrefix,
}

#[derive(Debug, Clone)]
struct Block {
    refs: usize,
    tokens: usize,
}

#[derive(Debug, Clone)]
struct Sequence {
    blocks: Vec<usize>,
    tokens: usize,
}

#[derive(Debug, Clone)]
pub struct Allocator {
    block_tokens: usize,
    capacity: usize,
    blocks: Vec<Option<Block>>,
    sequences: BTreeMap<String, Sequence>,
}

impl Allocator {
    pub fn new(capacity_blocks: usize, block_tokens: usize) -> Self {
        assert!(block_tokens > 0, "block size must be nonzero");
        Self {
            block_tokens,
            capacity: capacity_blocks,
            blocks: Vec::new(),
            sequences: BTreeMap::new(),
        }
    }

    pub fn capacity_blocks(&self) -> usize {
        self.capacity
    }
    pub fn used_blocks(&self) -> usize {
        self.blocks.iter().filter(|b| b.is_some()).count()
    }
    pub fn free_blocks(&self) -> usize {
        self.capacity - self.used_blocks()
    }
    pub fn block_tokens(&self) -> usize {
        self.block_tokens
    }
    pub fn sequence_tokens(&self, id: &str) -> Option<usize> {
        self.sequences.get(id).map(|s| s.tokens)
    }
    pub fn reference_count(&self, block: usize) -> Option<usize> {
        self.blocks
            .get(block)
            .and_then(Option::as_ref)
            .map(|b| b.refs)
    }
    pub fn block_ids(&self, id: &str) -> Option<&[usize]> {
        self.sequences.get(id).map(|s| s.blocks.as_slice())
    }

    pub fn create_sequence(&mut self, id: impl Into<String>) -> Result<(), AllocError> {
        let id = id.into();
        if self.sequences.contains_key(&id) {
            return Err(AllocError::DuplicateSequence(id));
        }
        self.sequences.insert(
            id,
            Sequence {
                blocks: Vec::new(),
                tokens: 0,
            },
        );
        Ok(())
    }

    pub fn share_prefix(
        &mut self,
        source: &str,
        new_id: impl Into<String>,
        prefix_tokens: usize,
    ) -> Result<(), AllocError> {
        let new_id = new_id.into();
        if self.sequences.contains_key(&new_id) {
            return Err(AllocError::DuplicateSequence(new_id));
        }
        let src = self
            .sequences
            .get(source)
            .ok_or_else(|| AllocError::UnknownSequence(source.to_owned()))?;
        if prefix_tokens > src.tokens
            || (!prefix_tokens.is_multiple_of(self.block_tokens) && prefix_tokens != src.tokens)
        {
            return Err(AllocError::InvalidPrefix);
        }
        let count = prefix_tokens.div_ceil(self.block_tokens);
        let ids = src.blocks[..count].to_vec();
        for &block in &ids {
            self.blocks[block]
                .as_mut()
                .expect("live sequence block")
                .refs += 1;
        }
        self.sequences.insert(
            new_id,
            Sequence {
                blocks: ids,
                tokens: prefix_tokens,
            },
        );
        Ok(())
    }

    pub fn grow(&mut self, id: &str, token_count: usize) -> Result<(), AllocError> {
        let seq = self
            .sequences
            .get(id)
            .ok_or_else(|| AllocError::UnknownSequence(id.to_owned()))?;
        let new_tokens =
            seq.tokens
                .checked_add(token_count)
                .ok_or(AllocError::CapacityExceeded {
                    requested: usize::MAX,
                    available: self.free_blocks(),
                })?;
        let old_blocks = seq.blocks.len();
        let new_blocks = new_tokens.div_ceil(self.block_tokens);
        let mut required = new_blocks.saturating_sub(old_blocks);
        let mut cow = BTreeSet::new();
        if token_count > 0 && old_blocks > 0 && !seq.tokens.is_multiple_of(self.block_tokens) {
            let last = *seq.blocks.last().unwrap();
            if self.blocks[last].as_ref().unwrap().refs > 1 {
                cow.insert(last);
            }
        }
        required += cow.len();
        if required > self.free_blocks() {
            return Err(AllocError::CapacityExceeded {
                requested: required,
                available: self.free_blocks(),
            });
        }
        if let Some(last) = cow.iter().next() {
            let old = self.blocks[*last].as_mut().unwrap();
            old.refs -= 1;
            let copied_tokens = old.tokens;
            let replacement = self.allocate_block(copied_tokens);
            let sequence = self.sequences.get_mut(id).unwrap();
            *sequence.blocks.last_mut().unwrap() = replacement;
        }
        let mut remaining = token_count;
        let last_block = self
            .sequences
            .get(id)
            .and_then(|seq| seq.blocks.last())
            .copied();
        if let Some(last) = last_block {
            let block = self.blocks[last].as_mut().unwrap();
            if block.tokens < self.block_tokens {
                let added = remaining.min(self.block_tokens - block.tokens);
                block.tokens += added;
                remaining -= added;
            }
        }
        let mut new_block_ids = Vec::new();
        while remaining > 0 {
            let occupied = remaining.min(self.block_tokens);
            let block = self.allocate_block(occupied);
            new_block_ids.push(block);
            remaining -= occupied;
        }
        let seq = self.sequences.get_mut(id).unwrap();
        seq.blocks.extend(new_block_ids);
        seq.tokens = new_tokens;
        Ok(())
    }

    pub fn release(&mut self, id: &str) -> Result<(), AllocError> {
        let seq = self
            .sequences
            .remove(id)
            .ok_or_else(|| AllocError::UnknownSequence(id.to_owned()))?;
        for block in seq.blocks {
            let entry = self.blocks[block]
                .as_mut()
                .expect("sequence references live block");
            entry.refs -= 1;
            if entry.refs == 0 {
                self.blocks[block] = None;
            }
        }
        Ok(())
    }

    pub fn allocated_tokens(&self) -> usize {
        self.blocks.iter().flatten().map(|b| b.tokens).sum()
    }
    pub fn reserved_tokens(&self) -> usize {
        self.used_blocks() * self.block_tokens
    }
    pub fn internal_waste(&self) -> usize {
        self.reserved_tokens() - self.allocated_tokens()
    }
    pub fn shared_blocks(&self) -> usize {
        self.blocks.iter().flatten().filter(|b| b.refs > 1).count()
    }

    fn allocate_block(&mut self, tokens: usize) -> usize {
        if let Some(index) = self.blocks.iter().position(Option::is_none) {
            self.blocks[index] = Some(Block { refs: 1, tokens });
            return index;
        }
        let index = self.blocks.len();
        assert!(index < self.capacity);
        self.blocks.push(Some(Block { refs: 1, tokens }));
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_on_write_and_capacity_failure_are_atomic() {
        let mut allocator = Allocator::new(3, 4);
        allocator.create_sequence("root").unwrap();
        allocator.grow("root", 3).unwrap();
        allocator.share_prefix("root", "child", 3).unwrap();
        let shared = allocator.block_ids("root").unwrap()[0];
        assert_eq!(allocator.reference_count(shared), Some(2));
        allocator.grow("child", 2).unwrap();
        assert_ne!(allocator.block_ids("child").unwrap()[0], shared);
        let before = allocator.block_ids("root").unwrap().to_vec();
        assert!(matches!(
            allocator.grow("root", 9),
            Err(AllocError::CapacityExceeded { .. })
        ));
        assert_eq!(allocator.block_ids("root").unwrap(), before);
        allocator.release("child").unwrap();
        assert_eq!(allocator.reference_count(shared), Some(1));
    }

    #[test]
    fn waste_counts_partial_tail_once_across_shared_prefixes() {
        let mut allocator = Allocator::new(4, 8);
        allocator.create_sequence("a").unwrap();
        allocator.grow("a", 5).unwrap();
        allocator.share_prefix("a", "b", 5).unwrap();
        assert_eq!(allocator.allocated_tokens(), 5);
        assert_eq!(allocator.internal_waste(), 3);
        assert_eq!(allocator.shared_blocks(), 1);
    }
}
