use std::collections::{HashMap, VecDeque};
use std::fmt;

pub type SequenceId = u64;

/// The tensor layout used to size one physical KV page.
///
/// A page contains K and V for every layer, KV head, head element, and token.
/// `alignment_bytes` is applied to the resulting byte count. Tenant quotas are
/// limits on uniquely allocated physical pages, not page-table references.
#[derive(Clone, Debug)]
pub struct CacheConfig {
    pub layers: usize,
    pub kv_heads: usize,
    pub head_dim: usize,
    pub block_tokens: usize,
    pub element_bytes: usize,
    pub alignment_bytes: usize,
    pub capacity_bytes: usize,
    pub tenant_quotas: HashMap<String, usize>,
}

impl CacheConfig {
    /// Return the aligned physical size of one KV page.
    pub fn block_bytes(&self) -> Result<usize, CacheError> {
        if self.layers == 0
            || self.kv_heads == 0
            || self.head_dim == 0
            || self.block_tokens == 0
            || self.element_bytes == 0
            || self.alignment_bytes == 0
        {
            return Err(CacheError::InvalidConfig(
                "dimensions, element size, and alignment must be nonzero",
            ));
        }

        let payload = self
            .layers
            .checked_mul(2)
            .and_then(|n| n.checked_mul(self.kv_heads))
            .and_then(|n| n.checked_mul(self.head_dim))
            .and_then(|n| n.checked_mul(self.block_tokens))
            .and_then(|n| n.checked_mul(self.element_bytes))
            .ok_or(CacheError::ArithmeticOverflow)?;
        let remainder = payload % self.alignment_bytes;
        if remainder == 0 {
            Ok(payload)
        } else {
            payload
                .checked_add(self.alignment_bytes - remainder)
                .ok_or(CacheError::ArithmeticOverflow)
        }
    }

    fn payload_bytes_per_block(&self) -> Result<usize, CacheError> {
        self.layers
            .checked_mul(2)
            .and_then(|n| n.checked_mul(self.kv_heads))
            .and_then(|n| n.checked_mul(self.head_dim))
            .and_then(|n| n.checked_mul(self.block_tokens))
            .and_then(|n| n.checked_mul(self.element_bytes))
            .ok_or(CacheError::ArithmeticOverflow)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheError {
    InvalidConfig(&'static str),
    ArithmeticOverflow,
    InvalidSequence(SequenceId),
    PrefixOutOfRange,
    QuotaExceeded {
        tenant: String,
    },
    CapacityExceeded {
        requested_blocks: usize,
        capacity_blocks: usize,
    },
    CapacityPinned,
    SequenceIdExhausted,
    ReferenceCountOverflow,
    InvariantViolation(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "invalid cache configuration: {reason}"),
            Self::ArithmeticOverflow => f.write_str("cache byte or token accounting overflow"),
            Self::InvalidSequence(id) => write!(f, "sequence {id} does not exist"),
            Self::PrefixOutOfRange => f.write_str("prefix length exceeds source sequence length"),
            Self::QuotaExceeded { tenant } => {
                write!(
                    f,
                    "tenant {tenant:?} has no quota capacity for another KV page"
                )
            }
            Self::CapacityExceeded {
                requested_blocks,
                capacity_blocks,
            } => write!(
                f,
                "request needs {requested_blocks} new KV pages, exceeding total capacity of {capacity_blocks}"
            ),
            Self::CapacityPinned => {
                f.write_str("cache capacity is exhausted and no unpinned sequence can be evicted")
            }
            Self::SequenceIdExhausted => f.write_str("sequence identifier space is exhausted"),
            Self::ReferenceCountOverflow => f.write_str("KV page reference count overflow"),
            Self::InvariantViolation(message) => write!(f, "cache invariant violation: {message}"),
        }
    }
}

impl std::error::Error for CacheError {}

/// A point-in-time view of resident memory.
///
/// `free_bytes` counts whole allocatable pages. `fragmentation_bytes` is the
/// capacity tail that cannot fit another page plus alignment padding inside
/// currently resident pages. `evictions` counts sequences removed by the
/// second-chance clock policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheStats {
    pub capacity_bytes: usize,
    pub resident_bytes: usize,
    pub free_bytes: usize,
    pub resident_blocks: usize,
    pub free_blocks: usize,
    pub sequences: usize,
    pub shared_blocks: usize,
    pub evictions: u64,
    pub payload_bytes_per_block: usize,
    pub block_bytes: usize,
    pub fragmentation_bytes: usize,
}

#[derive(Debug)]
struct Block {
    refs: usize,
    tenant: String,
}

#[derive(Debug)]
struct Sequence {
    tenant: String,
    tokens: usize,
    pages: Vec<usize>,
    pinned: bool,
    referenced: bool,
}

/// A CPU-only paged KV allocator model.
///
/// Page contents are intentionally abstract: the allocator models their
/// ownership and byte cost, while all mutations in this interface are appends.
/// Forks share page references; appending to a shared partial page performs a
/// copy-on-write page allocation before the branch grows.
#[derive(Debug)]
pub struct Cache {
    config: CacheConfig,
    block_bytes: usize,
    payload_bytes_per_block: usize,
    capacity_blocks: usize,
    blocks: Vec<Option<Block>>,
    free_ids: Vec<usize>,
    allocated_blocks: usize,
    tenant_blocks: HashMap<String, usize>,
    sequences: HashMap<SequenceId, Sequence>,
    clock: VecDeque<SequenceId>,
    next_sequence_id: Option<SequenceId>,
    evictions: u64,
}

impl Cache {
    pub fn new(config: CacheConfig) -> Result<Self, CacheError> {
        let payload_bytes_per_block = config.payload_bytes_per_block()?;
        let block_bytes = config.block_bytes()?;
        let capacity_blocks = config.capacity_bytes / block_bytes;
        Ok(Self {
            config,
            block_bytes,
            payload_bytes_per_block,
            capacity_blocks,
            // Slots are added lazily. A large configured capacity therefore
            // does not require a correspondingly large metadata allocation.
            blocks: Vec::new(),
            free_ids: Vec::new(),
            allocated_blocks: 0,
            tenant_blocks: HashMap::new(),
            sequences: HashMap::new(),
            clock: VecDeque::new(),
            next_sequence_id: Some(1),
            evictions: 0,
        })
    }

    pub fn create_sequence(&mut self, tenant: &str) -> Result<SequenceId, CacheError> {
        let id = self.take_sequence_id()?;
        let sequence = Sequence {
            tenant: tenant.to_owned(),
            tokens: 0,
            pages: Vec::new(),
            pinned: false,
            referenced: true,
        };
        self.sequences.insert(id, sequence);
        self.clock.push_back(id);
        Ok(id)
    }

    /// Append `tokens` tokens to a sequence, allocating pages as needed.
    ///
    /// The sequence length is unchanged when allocation fails. Clock eviction
    /// may still remove eligible victim sequences while attempting the request.
    pub fn append(&mut self, id: SequenceId, tokens: usize) -> Result<(), CacheError> {
        let (tenant, old_tokens, old_page_count, old_tail) = {
            let sequence = self
                .sequences
                .get(&id)
                .ok_or(CacheError::InvalidSequence(id))?;
            let new_tokens = sequence
                .tokens
                .checked_add(tokens)
                .ok_or(CacheError::ArithmeticOverflow)?;
            let new_page_count = pages_for_tokens(new_tokens, self.config.block_tokens)?;
            let cow_tail = tokens > 0
                && sequence.tokens % self.config.block_tokens != 0
                && sequence.pages.last().is_some_and(|page_id| {
                    self.blocks
                        .get(*page_id)
                        .and_then(Option::as_ref)
                        .is_some_and(|block| block.refs > 1)
                });
            (
                sequence.tenant.clone(),
                sequence.tokens,
                new_page_count.saturating_sub(sequence.pages.len()),
                cow_tail,
            )
        };

        if tokens == 0 {
            if let Some(sequence) = self.sequences.get_mut(&id) {
                sequence.referenced = true;
            }
            return Ok(());
        }

        // Reserve and allocate newly needed whole pages first. This can release
        // a fork's shared tail when a sibling is selected by the clock, in
        // which case the subsequent COW check may no longer need another page.
        self.ensure_allocations(old_page_count, &tenant, Some(id))?;
        let mut new_pages = Vec::with_capacity(old_page_count);
        for _ in 0..old_page_count {
            new_pages.push(self.allocate_page(&tenant)?);
        }

        let mut cow_page = None;
        let needs_cow = old_tail
            && self
                .sequences
                .get(&id)
                .and_then(|sequence| sequence.pages.last())
                .and_then(|page_id| self.blocks.get(*page_id))
                .and_then(Option::as_ref)
                .is_some_and(|block| block.refs > 1);
        if needs_cow {
            match self.ensure_allocations(1, &tenant, Some(id)) {
                Ok(()) => cow_page = Some(self.allocate_page(&tenant)?),
                Err(error) => {
                    // Evicting a sibling may have made this tail private, so
                    // recheck before reporting a quota or capacity failure.
                    let still_shared = self
                        .sequences
                        .get(&id)
                        .and_then(|sequence| sequence.pages.last())
                        .and_then(|page_id| self.blocks.get(*page_id))
                        .and_then(Option::as_ref)
                        .is_some_and(|block| block.refs > 1);
                    if still_shared {
                        for page_id in new_pages.drain(..) {
                            self.decref(page_id)?;
                        }
                        return Err(error);
                    }
                }
            }
        }

        let new_tokens = old_tokens
            .checked_add(tokens)
            .ok_or(CacheError::ArithmeticOverflow)?;
        let mut old_tail_page = None;
        {
            let sequence = self
                .sequences
                .get_mut(&id)
                .ok_or(CacheError::InvalidSequence(id))?;
            if let Some(cow_page_id) = cow_page {
                let tail = sequence.pages.last_mut().ok_or_else(|| {
                    CacheError::InvariantViolation("missing partial tail page".into())
                })?;
                old_tail_page = Some(std::mem::replace(tail, cow_page_id));
            }
            sequence.pages.extend(new_pages);
            sequence.tokens = new_tokens;
            sequence.referenced = true;
        }
        if let Some(page_id) = old_tail_page {
            self.decref(page_id)?;
        }
        Ok(())
    }

    /// Fork a sequence at a token boundary within its current logical length.
    /// Pages in the prefix, including a partial final page, are shared by
    /// reference and are isolated on a later append if they still have siblings.
    pub fn fork_prefix(
        &mut self,
        parent_id: SequenceId,
        prefix_tokens: usize,
    ) -> Result<SequenceId, CacheError> {
        let id = self
            .next_sequence_id
            .ok_or(CacheError::SequenceIdExhausted)?;
        let (tenant, pages) = {
            let parent = self
                .sequences
                .get(&parent_id)
                .ok_or(CacheError::InvalidSequence(parent_id))?;
            if prefix_tokens > parent.tokens {
                return Err(CacheError::PrefixOutOfRange);
            }
            let count = pages_for_tokens(prefix_tokens, self.config.block_tokens)?;
            let pages = parent.pages[..count].to_vec();
            for page_id in &pages {
                let refs = self
                    .blocks
                    .get(*page_id)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| {
                        CacheError::InvariantViolation("sequence references a free page".into())
                    })?
                    .refs;
                refs.checked_add(1)
                    .ok_or(CacheError::ReferenceCountOverflow)?;
            }
            (parent.tenant.clone(), pages)
        };

        for page_id in &pages {
            let block = self.blocks[*page_id].as_mut().ok_or_else(|| {
                CacheError::InvariantViolation("fork references a free page".into())
            })?;
            block.refs += 1;
        }
        let sequence = Sequence {
            tenant,
            tokens: prefix_tokens,
            pages,
            pinned: false,
            referenced: true,
        };
        self.sequences.insert(id, sequence);
        self.clock.push_back(id);
        self.advance_sequence_id(id);
        if let Some(parent) = self.sequences.get_mut(&parent_id) {
            parent.referenced = true;
        }
        Ok(id)
    }

    pub fn pin(&mut self, id: SequenceId, pinned: bool) -> Result<(), CacheError> {
        let sequence = self
            .sequences
            .get_mut(&id)
            .ok_or(CacheError::InvalidSequence(id))?;
        sequence.pinned = pinned;
        sequence.referenced = true;
        Ok(())
    }

    /// Release a sequence and all of its page-table references.
    pub fn release(&mut self, id: SequenceId) -> Result<(), CacheError> {
        let sequence = self
            .sequences
            .remove(&id)
            .ok_or(CacheError::InvalidSequence(id))?;
        self.clock.retain(|candidate| *candidate != id);
        for page_id in sequence.pages {
            self.decref(page_id)?;
        }
        Ok(())
    }

    pub fn sequence_tokens(&self, id: SequenceId) -> Result<usize, CacheError> {
        self.sequences
            .get(&id)
            .map(|sequence| sequence.tokens)
            .ok_or(CacheError::InvalidSequence(id))
    }

    pub fn stats(&self) -> CacheStats {
        let shared_blocks = self
            .blocks
            .iter()
            .filter_map(Option::as_ref)
            .filter(|block| block.refs > 1)
            .count();
        let free_blocks = self.capacity_blocks - self.allocated_blocks;
        let resident_bytes = self.allocated_blocks * self.block_bytes;
        let free_bytes = free_blocks * self.block_bytes;
        let capacity_tail = self.config.capacity_bytes % self.block_bytes;
        let resident_padding =
            self.allocated_blocks * (self.block_bytes - self.payload_bytes_per_block);
        CacheStats {
            capacity_bytes: self.config.capacity_bytes,
            resident_bytes,
            free_bytes,
            resident_blocks: self.allocated_blocks,
            free_blocks,
            sequences: self.sequences.len(),
            shared_blocks,
            evictions: self.evictions,
            payload_bytes_per_block: self.payload_bytes_per_block,
            block_bytes: self.block_bytes,
            fragmentation_bytes: capacity_tail + resident_padding,
        }
    }

    /// Check page-table/refcount, tenant-accounting, and byte-capacity invariants.
    pub fn validate(&self) -> Result<(), CacheError> {
        if self.allocated_blocks > self.capacity_blocks {
            return Err(CacheError::InvariantViolation(
                "resident pages exceed configured capacity".into(),
            ));
        }

        let mut refs_by_page = HashMap::<usize, usize>::new();
        for (id, sequence) in &self.sequences {
            let expected_pages = pages_for_tokens(sequence.tokens, self.config.block_tokens)?;
            if sequence.pages.len() != expected_pages {
                return Err(CacheError::InvariantViolation(format!(
                    "sequence {id} has {} pages for {} tokens (expected {expected_pages})",
                    sequence.pages.len(),
                    sequence.tokens
                )));
            }
            for page_id in &sequence.pages {
                *refs_by_page.entry(*page_id).or_default() += 1;
                let block = self
                    .blocks
                    .get(*page_id)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| {
                        CacheError::InvariantViolation(format!(
                            "sequence {id} references a free page"
                        ))
                    })?;
                if block.tenant != sequence.tenant {
                    return Err(CacheError::InvariantViolation(format!(
                        "sequence {id} references a page owned by another tenant"
                    )));
                }
            }
        }

        let mut actual_tenant_blocks = HashMap::<String, usize>::new();
        let mut actual_allocated = 0usize;
        for (page_id, slot) in self.blocks.iter().enumerate() {
            match slot {
                Some(block) => {
                    actual_allocated += 1;
                    let expected = refs_by_page.get(&page_id).copied().unwrap_or(0);
                    if block.refs == 0 || block.refs != expected {
                        return Err(CacheError::InvariantViolation(format!(
                            "page {page_id} has refcount {}, page tables name it {expected} times",
                            block.refs
                        )));
                    }
                    *actual_tenant_blocks
                        .entry(block.tenant.clone())
                        .or_default() += 1;
                }
                None => {
                    if refs_by_page.contains_key(&page_id) {
                        return Err(CacheError::InvariantViolation(format!(
                            "page table names vacant page {page_id}"
                        )));
                    }
                }
            }
        }
        if actual_allocated != self.allocated_blocks {
            return Err(CacheError::InvariantViolation(format!(
                "allocated counter is {}, slot table contains {actual_allocated}",
                self.allocated_blocks
            )));
        }
        if actual_tenant_blocks != self.tenant_blocks {
            return Err(CacheError::InvariantViolation(
                "tenant page counts do not match allocated pages".into(),
            ));
        }
        if actual_tenant_blocks.iter().any(|(tenant, count)| {
            self.config
                .tenant_quotas
                .get(tenant)
                .is_some_and(|quota| count > quota)
        }) {
            return Err(CacheError::InvariantViolation(
                "a tenant exceeds its configured physical-page quota".into(),
            ));
        }
        if self.free_ids.len() + self.allocated_blocks != self.blocks.len() {
            return Err(CacheError::InvariantViolation(
                "free page list does not match slot table".into(),
            ));
        }
        let mut unique_free = self.free_ids.clone();
        unique_free.sort_unstable();
        unique_free.dedup();
        if unique_free.len() != self.free_ids.len()
            || unique_free
                .iter()
                .any(|page_id| self.blocks.get(*page_id).is_none_or(Option::is_some))
        {
            return Err(CacheError::InvariantViolation(
                "free page list contains a duplicate or occupied slot".into(),
            ));
        }
        let mut clock_ids = HashMap::<SequenceId, usize>::new();
        for id in &self.clock {
            if !self.sequences.contains_key(id) {
                return Err(CacheError::InvariantViolation(
                    "clock contains an unknown sequence".into(),
                ));
            }
            *clock_ids.entry(*id).or_default() += 1;
        }
        if self.clock.len() != self.sequences.len()
            || self
                .sequences
                .keys()
                .any(|id| clock_ids.get(id).copied() != Some(1))
        {
            return Err(CacheError::InvariantViolation(
                "clock must contain every live sequence exactly once".into(),
            ));
        }
        Ok(())
    }

    fn take_sequence_id(&mut self) -> Result<SequenceId, CacheError> {
        let id = self
            .next_sequence_id
            .ok_or(CacheError::SequenceIdExhausted)?;
        self.advance_sequence_id(id);
        Ok(id)
    }

    fn advance_sequence_id(&mut self, id: SequenceId) {
        self.next_sequence_id = id.checked_add(1);
    }

    fn ensure_allocations(
        &mut self,
        requested: usize,
        tenant: &str,
        protect: Option<SequenceId>,
    ) -> Result<(), CacheError> {
        if requested == 0 {
            return Ok(());
        }
        if requested > self.capacity_blocks {
            return Err(CacheError::CapacityExceeded {
                requested_blocks: requested,
                capacity_blocks: self.capacity_blocks,
            });
        }
        if let Some(quota) = self.config.tenant_quotas.get(tenant).copied() {
            if requested > quota {
                return Err(CacheError::QuotaExceeded {
                    tenant: tenant.to_owned(),
                });
            }
            loop {
                let owned = self.tenant_blocks.get(tenant).copied().unwrap_or(0);
                if owned
                    .checked_add(requested)
                    .ok_or(CacheError::ArithmeticOverflow)?
                    <= quota
                {
                    break;
                }
                if !self.evict_one(protect, Some(tenant)) {
                    return Err(CacheError::QuotaExceeded {
                        tenant: tenant.to_owned(),
                    });
                }
            }
        }
        while self.capacity_blocks - self.allocated_blocks < requested {
            if !self.evict_one(protect, None) {
                return Err(CacheError::CapacityPinned);
            }
        }
        Ok(())
    }

    fn allocate_page(&mut self, tenant: &str) -> Result<usize, CacheError> {
        if self.capacity_blocks <= self.allocated_blocks {
            return Err(CacheError::CapacityPinned);
        }
        if let Some(quota) = self.config.tenant_quotas.get(tenant) {
            let owned = self.tenant_blocks.get(tenant).copied().unwrap_or(0);
            if owned >= *quota {
                return Err(CacheError::QuotaExceeded {
                    tenant: tenant.to_owned(),
                });
            }
        }
        let page_id = if let Some(id) = self.free_ids.pop() {
            self.blocks[id] = Some(Block {
                refs: 1,
                tenant: tenant.to_owned(),
            });
            id
        } else {
            let id = self.blocks.len();
            self.blocks.push(Some(Block {
                refs: 1,
                tenant: tenant.to_owned(),
            }));
            id
        };
        self.allocated_blocks += 1;
        *self.tenant_blocks.entry(tenant.to_owned()).or_default() += 1;
        Ok(page_id)
    }

    fn decref(&mut self, page_id: usize) -> Result<(), CacheError> {
        let should_free = {
            let block = self
                .blocks
                .get_mut(page_id)
                .and_then(Option::as_mut)
                .ok_or_else(|| {
                    CacheError::InvariantViolation(format!(
                        "attempted to release free page {page_id}"
                    ))
                })?;
            if block.refs == 0 {
                return Err(CacheError::InvariantViolation(format!(
                    "page {page_id} has a zero reference count"
                )));
            }
            block.refs -= 1;
            block.refs == 0
        };
        if should_free {
            let block = self.blocks[page_id].take().ok_or_else(|| {
                CacheError::InvariantViolation("released page disappeared".into())
            })?;
            self.free_ids.push(page_id);
            self.allocated_blocks -= 1;
            let owned = self.tenant_blocks.get_mut(&block.tenant).ok_or_else(|| {
                CacheError::InvariantViolation("tenant count missing for allocated page".into())
            })?;
            *owned -= 1;
            if *owned == 0 {
                self.tenant_blocks.remove(&block.tenant);
            }
        }
        Ok(())
    }

    /// Select and evict one sequence using a second-chance clock scan.
    fn evict_one(&mut self, protect: Option<SequenceId>, tenant: Option<&str>) -> bool {
        let scan_budget = self.clock.len().saturating_mul(2);
        for _ in 0..scan_budget {
            let Some(id) = self.clock.pop_front() else {
                return false;
            };
            let Some(sequence) = self.sequences.get_mut(&id) else {
                continue;
            };
            if Some(id) == protect
                || sequence.pinned
                || tenant.is_some_and(|expected| sequence.tenant != expected)
            {
                self.clock.push_back(id);
                continue;
            }
            if sequence.referenced {
                sequence.referenced = false;
                self.clock.push_back(id);
                continue;
            }
            let sequence = self
                .sequences
                .remove(&id)
                .expect("sequence was just inspected");
            for page_id in sequence.pages {
                // All IDs were validated at insertion time; this can only fail
                // after an internal programming error, in which case this
                // eviction still safely removes the bad page-table owner.
                let _ = self.decref(page_id);
            }
            self.evictions = self.evictions.saturating_add(1);
            return true;
        }
        false
    }
}

fn pages_for_tokens(tokens: usize, block_tokens: usize) -> Result<usize, CacheError> {
    let whole = tokens / block_tokens;
    if tokens.is_multiple_of(block_tokens) {
        Ok(whole)
    } else {
        whole.checked_add(1).ok_or(CacheError::ArithmeticOverflow)
    }
}
