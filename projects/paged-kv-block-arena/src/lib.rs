//! A fixed-capacity CPU arena for paged token state with shared sequence prefixes.
//!
//! The backing slab contains `capacity * block_tokens * state_width` real `f32`
//! values and is allocated once. Sequence tables refer to generation-tagged
//! physical blocks. Forking shares those blocks; writes to shared blocks reserve
//! and populate a private copy before changing a sequence.

use std::collections::HashMap;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SequenceId(u64);

impl SequenceId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlockHandle {
    index: usize,
    generation: u64,
}

impl BlockHandle {
    pub fn index(self) -> usize {
        self.index
    }

    pub fn generation(self) -> u64 {
        self.generation
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ArenaError {
    InvalidConfiguration(&'static str),
    InvalidSequence(SequenceId),
    InvalidBlockIndex { sequence: SequenceId, block: usize },
    InvalidHandle(BlockHandle),
    PositionOutOfBounds { position: usize, length: usize },
    StateWidth { expected: usize, actual: usize },
    IncompleteToken { values: usize, width: usize },
    NoSpace { needed: usize, available: usize },
    RefcountOverflow(BlockHandle),
    SequenceIdExhausted,
    LengthOverflow,
    MetadataAllocationFailed,
    InvariantViolation(String),
}

impl fmt::Display for ArenaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration(reason) => {
                write!(f, "invalid arena configuration: {reason}")
            }
            Self::InvalidSequence(id) => write!(f, "unknown sequence {}", id.0),
            Self::InvalidBlockIndex { sequence, block } => {
                write!(f, "sequence {} has no block {block}", sequence.0)
            }
            Self::InvalidHandle(handle) => write!(
                f,
                "stale or invalid block handle {}:{}",
                handle.index, handle.generation
            ),
            Self::PositionOutOfBounds { position, length } => {
                write!(
                    f,
                    "token position {position} is outside sequence length {length}"
                )
            }
            Self::StateWidth { expected, actual } => {
                write!(f, "token state width is {actual}; expected {expected}")
            }
            Self::IncompleteToken { values, width } => {
                write!(
                    f,
                    "{values} values do not contain whole states of width {width}"
                )
            }
            Self::NoSpace { needed, available } => {
                write!(
                    f,
                    "arena needs {needed} blocks but only {available} are free"
                )
            }
            Self::RefcountOverflow(handle) => write!(
                f,
                "reference count overflow for block {}:{}",
                handle.index, handle.generation
            ),
            Self::SequenceIdExhausted => f.write_str("sequence identifier space exhausted"),
            Self::LengthOverflow => f.write_str("sequence length arithmetic overflow"),
            Self::MetadataAllocationFailed => f.write_str("unable to reserve arena metadata"),
            Self::InvariantViolation(reason) => write!(f, "arena invariant violation: {reason}"),
        }
    }
}

impl std::error::Error for ArenaError {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArenaStats {
    pub capacity_blocks: usize,
    pub live_blocks: usize,
    pub free_blocks: usize,
    pub retired_blocks: usize,
    pub peak_live_blocks: usize,
    /// COW payload bytes copied since arena creation.
    pub copied_bytes: u128,
    pub sequence_count: usize,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    generation: u64,
    references: u32,
    live: bool,
    retired: bool,
}

#[derive(Debug)]
struct Sequence {
    blocks: Vec<BlockHandle>,
    length: usize,
}

/// Fixed-capacity storage for token state and sequence block tables.
#[derive(Debug)]
pub struct Arena {
    block_tokens: usize,
    state_width: usize,
    token_floats: usize,
    block_floats: usize,
    storage: Vec<f32>,
    slots: Vec<Slot>,
    free: Vec<usize>,
    sequences: HashMap<SequenceId, Sequence>,
    next_sequence_id: u64,
    live_blocks: usize,
    peak_live_blocks: usize,
    copied_bytes: u128,
}

impl Arena {
    /// Creates a fixed slab. `state_width` is the number of `f32` values per token.
    pub fn new(
        capacity_blocks: usize,
        block_tokens: usize,
        state_width: usize,
    ) -> Result<Self, ArenaError> {
        if capacity_blocks == 0 {
            return Err(ArenaError::InvalidConfiguration("capacity must be nonzero"));
        }
        if block_tokens == 0 {
            return Err(ArenaError::InvalidConfiguration(
                "block token count must be nonzero",
            ));
        }
        if state_width == 0 {
            return Err(ArenaError::InvalidConfiguration(
                "state width must be nonzero",
            ));
        }
        let token_floats = state_width;
        let block_floats =
            block_tokens
                .checked_mul(token_floats)
                .ok_or(ArenaError::InvalidConfiguration(
                    "block size overflows usize",
                ))?;
        let total_floats =
            capacity_blocks
                .checked_mul(block_floats)
                .ok_or(ArenaError::InvalidConfiguration(
                    "slab size overflows usize",
                ))?;

        let mut storage = Vec::new();
        storage
            .try_reserve_exact(total_floats)
            .map_err(|_| ArenaError::InvalidConfiguration("unable to allocate fixed state slab"))?;
        storage.resize(total_floats, 0.0);

        let mut slots = Vec::new();
        slots
            .try_reserve_exact(capacity_blocks)
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        slots.resize(
            capacity_blocks,
            Slot {
                generation: 1,
                references: 0,
                live: false,
                retired: false,
            },
        );

        let mut free = Vec::new();
        free.try_reserve_exact(capacity_blocks)
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        free.extend((0..capacity_blocks).rev());

        Ok(Self {
            block_tokens,
            state_width,
            token_floats,
            block_floats,
            storage,
            slots,
            free,
            sequences: HashMap::new(),
            next_sequence_id: 1,
            live_blocks: 0,
            peak_live_blocks: 0,
            copied_bytes: 0,
        })
    }

    pub fn block_tokens(&self) -> usize {
        self.block_tokens
    }

    pub fn state_width(&self) -> usize {
        self.state_width
    }

    pub fn create_sequence(&mut self) -> Result<SequenceId, ArenaError> {
        let id = self.next_id()?;
        self.sequences
            .try_reserve(1)
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        self.sequences.insert(
            id,
            Sequence {
                blocks: Vec::new(),
                length: 0,
            },
        );
        self.next_sequence_id = id.0.checked_add(1).ok_or(ArenaError::SequenceIdExhausted)?;
        Ok(id)
    }

    /// Creates a new sequence whose block table initially shares the source.
    pub fn fork(&mut self, source: SequenceId) -> Result<SequenceId, ArenaError> {
        let source_seq = self
            .sequences
            .get(&source)
            .ok_or(ArenaError::InvalidSequence(source))?;
        for handle in &source_seq.blocks {
            let slot = self.checked_slot(*handle)?;
            if slot.references == u32::MAX {
                return Err(ArenaError::RefcountOverflow(*handle));
            }
        }
        let id = self.next_id()?;
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(source_seq.blocks.len())
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        blocks.extend_from_slice(&source_seq.blocks);
        let length = source_seq.length;
        self.sequences
            .try_reserve(1)
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;

        for handle in &blocks {
            self.slots[handle.index].references += 1;
        }
        self.sequences.insert(id, Sequence { blocks, length });
        self.next_sequence_id = id.0.checked_add(1).ok_or(ArenaError::SequenceIdExhausted)?;
        Ok(id)
    }

    /// Appends complete token states. Allocation failure leaves the sequence unchanged.
    pub fn append(&mut self, sequence: SequenceId, states: &[f32]) -> Result<(), ArenaError> {
        if !states.len().is_multiple_of(self.state_width) {
            return Err(ArenaError::IncompleteToken {
                values: states.len(),
                width: self.state_width,
            });
        }
        let added_tokens = states.len() / self.state_width;
        if added_tokens == 0 {
            self.sequence(sequence)?;
            return Ok(());
        }
        let (old_length, old_blocks, cow_last) = {
            let seq = self.sequence(sequence)?;
            let new_len = seq
                .length
                .checked_add(added_tokens)
                .ok_or(ArenaError::LengthOverflow)?;
            let partial = seq.length % self.block_tokens;
            let cow = if partial != 0 {
                let last = *seq
                    .blocks
                    .last()
                    .expect("nonempty partial sequence has a block");
                self.checked_slot(last)?.references > 1
            } else {
                false
            };
            (new_len, seq.blocks.len(), cow)
        };
        let old_len = self.sequence(sequence)?.length;
        let offset = old_len % self.block_tokens;
        let room = if offset == 0 {
            0
        } else {
            self.block_tokens - offset
        };
        let beyond_partial = added_tokens.saturating_sub(room);
        let new_block_count = div_ceil(beyond_partial, self.block_tokens)?;
        let required = new_block_count
            .checked_add(usize::from(cow_last))
            .ok_or(ArenaError::LengthOverflow)?;
        let required_table = old_blocks
            .checked_add(new_block_count)
            .ok_or(ArenaError::LengthOverflow)?;
        {
            let seq = self
                .sequences
                .get_mut(&sequence)
                .expect("sequence checked above");
            seq.blocks
                .try_reserve(required_table.saturating_sub(seq.blocks.len()))
                .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        }
        let mut reserved = Vec::new();
        reserved
            .try_reserve_exact(required)
            .map_err(|_| ArenaError::MetadataAllocationFailed)?;
        self.reserve_blocks(required, &mut reserved)?;

        let mut cursor = 0;
        if cow_last {
            let replacement = reserved[cursor];
            cursor += 1;
            let old = *self
                .sequences
                .get(&sequence)
                .expect("sequence checked above")
                .blocks
                .last()
                .expect("COW requires a final block");
            let valid_tokens = old_len % self.block_tokens;
            self.copy_valid_payload(old, replacement, valid_tokens);
            *self
                .sequences
                .get_mut(&sequence)
                .expect("sequence checked above")
                .blocks
                .last_mut()
                .expect("COW requires a final block") = replacement;
            self.release_reference(old);
            self.copied_bytes +=
                (valid_tokens * self.token_floats * std::mem::size_of::<f32>()) as u128;
        }
        {
            let seq = self
                .sequences
                .get_mut(&sequence)
                .expect("sequence checked above");
            for handle in reserved.into_iter().skip(cursor) {
                seq.blocks.push(handle);
            }
        }

        for token_index in 0..added_tokens {
            let sequence_position = old_len + token_index;
            let source_start = token_index * self.token_floats;
            self.write_position(
                sequence,
                sequence_position,
                &states[source_start..source_start + self.token_floats],
            );
        }
        self.sequences
            .get_mut(&sequence)
            .expect("sequence checked above")
            .length = old_length;
        Ok(())
    }

    /// Overwrites a logical token, copying its physical block first when shared.
    pub fn write_token(
        &mut self,
        sequence: SequenceId,
        position: usize,
        state: &[f32],
    ) -> Result<(), ArenaError> {
        self.check_state_width(state)?;
        let (length, block_index, handle, shared) = {
            let seq = self.sequence(sequence)?;
            if position >= seq.length {
                return Err(ArenaError::PositionOutOfBounds {
                    position,
                    length: seq.length,
                });
            }
            let block_index = position / self.block_tokens;
            let handle = seq.blocks[block_index];
            (
                seq.length,
                block_index,
                handle,
                self.checked_slot(handle)?.references > 1,
            )
        };
        if shared {
            let mut reserved = Vec::new();
            reserved
                .try_reserve_exact(1)
                .map_err(|_| ArenaError::MetadataAllocationFailed)?;
            self.reserve_blocks(1, &mut reserved)?;
            let replacement = reserved[0];
            let first_position = block_index * self.block_tokens;
            let valid_tokens = (length - first_position).min(self.block_tokens);
            self.copy_valid_payload(handle, replacement, valid_tokens);
            let seq = self
                .sequences
                .get_mut(&sequence)
                .expect("sequence checked above");
            seq.blocks[block_index] = replacement;
            self.release_reference(handle);
            self.copied_bytes +=
                (valid_tokens * self.token_floats * std::mem::size_of::<f32>()) as u128;
        }
        self.write_position(sequence, position, state);
        Ok(())
    }

    /// Truncates a sequence and releases blocks no longer in its table.
    pub fn truncate(&mut self, sequence: SequenceId, new_length: usize) -> Result<(), ArenaError> {
        let seq = self.sequence(sequence)?;
        if new_length > seq.length {
            return Err(ArenaError::PositionOutOfBounds {
                position: new_length,
                length: seq.length,
            });
        }
        if new_length == seq.length {
            return Ok(());
        }
        let needed = div_ceil(new_length, self.block_tokens)?;
        let tail = {
            let seq = self
                .sequences
                .get_mut(&sequence)
                .expect("sequence checked above");
            seq.length = new_length;
            if new_length != 0 && !new_length.is_multiple_of(self.block_tokens) {
                Some(seq.blocks[needed - 1])
            } else {
                None
            }
        };
        loop {
            let removed = {
                let seq = self
                    .sequences
                    .get_mut(&sequence)
                    .expect("sequence checked above");
                if seq.blocks.len() > needed {
                    seq.blocks.pop()
                } else {
                    None
                }
            };
            let Some(handle) = removed else {
                break;
            };
            self.release_reference(handle);
        }
        if let Some(handle) = tail {
            if self.checked_slot(handle)?.references == 1 {
                let valid = new_length % self.block_tokens;
                self.zero_payload_range(handle, valid, self.block_tokens - valid);
            }
        }
        Ok(())
    }

    /// Releases a sequence and all of its block references.
    pub fn release(&mut self, sequence: SequenceId) -> Result<(), ArenaError> {
        let seq = self
            .sequences
            .remove(&sequence)
            .ok_or(ArenaError::InvalidSequence(sequence))?;
        for handle in seq.blocks {
            self.release_reference(handle);
        }
        Ok(())
    }

    pub fn len(&self, sequence: SequenceId) -> Result<usize, ArenaError> {
        Ok(self.sequence(sequence)?.length)
    }

    pub fn block_handle(
        &self,
        sequence: SequenceId,
        block: usize,
    ) -> Result<BlockHandle, ArenaError> {
        let seq = self.sequence(sequence)?;
        seq.blocks
            .get(block)
            .copied()
            .ok_or(ArenaError::InvalidBlockIndex { sequence, block })
    }

    /// Checks whether a previously obtained generation-tagged handle still names a live block.
    pub fn validate_handle(&self, handle: BlockHandle) -> Result<(), ArenaError> {
        self.checked_slot(handle).map(|_| ())
    }

    pub fn read_token_into(
        &self,
        sequence: SequenceId,
        position: usize,
        output: &mut [f32],
    ) -> Result<(), ArenaError> {
        self.check_state_width(output)?;
        let seq = self.sequence(sequence)?;
        if position >= seq.length {
            return Err(ArenaError::PositionOutOfBounds {
                position,
                length: seq.length,
            });
        }
        let handle = seq.blocks[position / self.block_tokens];
        self.checked_slot(handle)?;
        let token_in_block = position % self.block_tokens;
        let start = handle.index * self.block_floats + token_in_block * self.token_floats;
        output.copy_from_slice(&self.storage[start..start + self.token_floats]);
        Ok(())
    }

    pub fn stats(&self) -> ArenaStats {
        ArenaStats {
            capacity_blocks: self.slots.len(),
            live_blocks: self.live_blocks,
            free_blocks: self.free.len(),
            retired_blocks: self.slots.iter().filter(|slot| slot.retired).count(),
            peak_live_blocks: self.peak_live_blocks,
            copied_bytes: self.copied_bytes,
            sequence_count: self.sequences.len(),
        }
    }

    /// Validates table lengths, generations, exact reference counts, and slot accounting.
    pub fn check_invariants(&self) -> Result<(), ArenaError> {
        if self.storage.len() != self.slots.len() * self.block_floats {
            return Err(ArenaError::InvariantViolation(
                "slab length differs from configured capacity".into(),
            ));
        }
        let mut expected_refs = vec![0u32; self.slots.len()];
        for (id, sequence) in &self.sequences {
            let expected_blocks = div_ceil(sequence.length, self.block_tokens)?;
            if sequence.blocks.len() != expected_blocks {
                return Err(ArenaError::InvariantViolation(format!(
                    "sequence {} has {} blocks for length {} (expected {expected_blocks})",
                    id.0,
                    sequence.blocks.len(),
                    sequence.length
                )));
            }
            for handle in &sequence.blocks {
                self.checked_slot(*handle)?;
                expected_refs[handle.index] =
                    expected_refs[handle.index].checked_add(1).ok_or_else(|| {
                        ArenaError::InvariantViolation(
                            "reference count overflow while checking".into(),
                        )
                    })?;
            }
        }
        let mut on_free = vec![false; self.slots.len()];
        for index in &self.free {
            if *index >= on_free.len() || on_free[*index] {
                return Err(ArenaError::InvariantViolation(
                    "free list has an invalid or duplicate index".into(),
                ));
            }
            on_free[*index] = true;
        }
        let mut live = 0usize;
        let mut retired = 0usize;
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.live {
                live += 1;
                if slot.retired
                    || slot.references == 0
                    || slot.references != expected_refs[index]
                    || on_free[index]
                {
                    return Err(ArenaError::InvariantViolation(format!(
                        "live slot {index} has inconsistent accounting"
                    )));
                }
            } else if slot.retired {
                retired += 1;
                if slot.references != 0 || on_free[index] {
                    return Err(ArenaError::InvariantViolation(format!(
                        "retired slot {index} is referenced or free"
                    )));
                }
            } else if slot.references != 0 || !on_free[index] || expected_refs[index] != 0 {
                return Err(ArenaError::InvariantViolation(format!(
                    "free slot {index} has inconsistent accounting"
                )));
            }
        }
        if live != self.live_blocks || live + self.free.len() + retired != self.slots.len() {
            return Err(ArenaError::InvariantViolation(
                "capacity does not equal live + free + retired".into(),
            ));
        }
        Ok(())
    }

    fn next_id(&self) -> Result<SequenceId, ArenaError> {
        if self.next_sequence_id == u64::MAX {
            return Err(ArenaError::SequenceIdExhausted);
        }
        Ok(SequenceId(self.next_sequence_id))
    }

    fn sequence(&self, id: SequenceId) -> Result<&Sequence, ArenaError> {
        self.sequences
            .get(&id)
            .ok_or(ArenaError::InvalidSequence(id))
    }

    fn check_state_width(&self, state: &[f32]) -> Result<(), ArenaError> {
        if state.len() == self.state_width {
            Ok(())
        } else {
            Err(ArenaError::StateWidth {
                expected: self.state_width,
                actual: state.len(),
            })
        }
    }

    fn checked_slot(&self, handle: BlockHandle) -> Result<&Slot, ArenaError> {
        match self.slots.get(handle.index) {
            Some(slot) if slot.live && !slot.retired && slot.generation == handle.generation => {
                Ok(slot)
            }
            _ => Err(ArenaError::InvalidHandle(handle)),
        }
    }

    fn reserve_blocks(
        &mut self,
        count: usize,
        output: &mut Vec<BlockHandle>,
    ) -> Result<(), ArenaError> {
        if self.free.len() < count {
            return Err(ArenaError::NoSpace {
                needed: count,
                available: self.free.len(),
            });
        }
        for _ in 0..count {
            let index = self.free.pop().expect("free count checked");
            let slot = &mut self.slots[index];
            debug_assert!(!slot.live && !slot.retired && slot.references == 0);
            slot.live = true;
            slot.references = 1;
            let handle = BlockHandle {
                index,
                generation: slot.generation,
            };
            let start = index * self.block_floats;
            self.storage[start..start + self.block_floats].fill(0.0);
            output.push(handle);
            self.live_blocks += 1;
            self.peak_live_blocks = self.peak_live_blocks.max(self.live_blocks);
        }
        Ok(())
    }

    fn release_reference(&mut self, handle: BlockHandle) {
        let slot = &mut self.slots[handle.index];
        debug_assert!(slot.live && slot.generation == handle.generation && slot.references > 0);
        slot.references -= 1;
        if slot.references == 0 {
            slot.live = false;
            self.live_blocks -= 1;
            if let Some(next_generation) = slot.generation.checked_add(1) {
                slot.generation = next_generation;
                self.free.push(handle.index);
            } else {
                slot.retired = true;
            }
        }
    }

    fn copy_valid_payload(
        &mut self,
        source: BlockHandle,
        target: BlockHandle,
        valid_tokens: usize,
    ) {
        debug_assert!(self.checked_slot(source).is_ok());
        debug_assert!(self.checked_slot(target).is_ok());
        let floats = valid_tokens * self.token_floats;
        let source_start = source.index * self.block_floats;
        let target_start = target.index * self.block_floats;
        self.storage
            .copy_within(source_start..source_start + floats, target_start);
    }

    fn zero_payload_range(&mut self, handle: BlockHandle, start_token: usize, count: usize) {
        let start = handle.index * self.block_floats + start_token * self.token_floats;
        let end = start + count * self.token_floats;
        self.storage[start..end].fill(0.0);
    }

    fn write_position(&mut self, sequence: SequenceId, position: usize, state: &[f32]) {
        let handle = self
            .sequences
            .get(&sequence)
            .expect("sequence checked before write")
            .blocks[position / self.block_tokens];
        let token_in_block = position % self.block_tokens;
        let start = handle.index * self.block_floats + token_in_block * self.token_floats;
        self.storage[start..start + self.token_floats].copy_from_slice(state);
    }
}

fn div_ceil(value: usize, divisor: usize) -> Result<usize, ArenaError> {
    if value == 0 {
        return Ok(0);
    }
    value
        .checked_add(divisor - 1)
        .map(|sum| sum / divisor)
        .ok_or(ArenaError::LengthOverflow)
}

#[cfg(test)]
mod tests {
    use super::{Arena, ArenaError};

    fn token(value: f32) -> [f32; 2] {
        [value, value + 0.5]
    }

    #[test]
    fn forked_partial_append_and_overwrite_are_copy_on_write() {
        let mut arena = Arena::new(8, 4, 2).unwrap();
        let source = arena.create_sequence().unwrap();
        arena.append(source, &token(1.0)).unwrap();
        let fork = arena.fork(source).unwrap();

        arena.append(source, &token(2.0)).unwrap();
        arena.write_token(fork, 0, &token(9.0)).unwrap();

        let mut observed = [0.0; 2];
        arena.read_token_into(source, 0, &mut observed).unwrap();
        assert_eq!(observed, token(1.0));
        arena.read_token_into(fork, 0, &mut observed).unwrap();
        assert_eq!(observed, token(9.0));
        assert!(arena.stats().copied_bytes > 0);
        arena.check_invariants().unwrap();
    }

    #[test]
    fn multi_block_exhaustion_is_transactional_and_recovery_reuses_capacity() {
        let mut arena = Arena::new(2, 2, 2).unwrap();
        let sequence = arena.create_sequence().unwrap();
        arena.append(sequence, &[1.0, 2.0]).unwrap();
        let shared = arena.fork(sequence).unwrap();
        let before = arena.stats();
        assert!(matches!(
            arena.append(sequence, &[3.0, 4.0, 5.0, 6.0, 7.0, 8.0]),
            Err(ArenaError::NoSpace { .. })
        ));
        assert_eq!(arena.len(sequence).unwrap(), 1);
        assert_eq!(arena.stats().live_blocks, before.live_blocks);
        arena.release(shared).unwrap();
        arena
            .append(sequence, &[3.0, 4.0, 5.0, 6.0, 7.0, 8.0])
            .unwrap();
        assert_eq!(arena.len(sequence).unwrap(), 4);
        arena.check_invariants().unwrap();
    }

    #[test]
    fn released_generation_tagged_handle_is_rejected_after_reuse() {
        let mut arena = Arena::new(1, 2, 1).unwrap();
        let first = arena.create_sequence().unwrap();
        arena.append(first, &[11.0]).unwrap();
        let stale = arena.block_handle(first, 0).unwrap();
        arena.release(first).unwrap();
        let second = arena.create_sequence().unwrap();
        arena.append(second, &[22.0]).unwrap();
        let current = arena.block_handle(second, 0).unwrap();
        assert_eq!(stale.index(), current.index());
        assert_ne!(stale.generation(), current.generation());
        assert!(matches!(
            arena.validate_handle(stale),
            Err(ArenaError::InvalidHandle(_))
        ));
        arena.validate_handle(current).unwrap();
    }
}
