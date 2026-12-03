//! A bounded, tenant-isolated cache for reusable token-prefix state.
//!
//! Each tenant gets an independent radix trie. Immutable state payloads are
//! interned per tenant by a stable fingerprint and then compared byte-for-byte,
//! so a fingerprint collision can never return the wrong state or reuse another
//! tenant's block. Cache residency is bounded by token and payload-byte limits.
//! Returned [`CacheHit`] values own an `Arc` lease and remain valid after eviction.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

const PROBATION: u8 = 0;
const PROTECTED: u8 = 1;

type InternedBlocks = HashMap<(String, u64), Vec<Weak<CacheBlock>>>;

/// Limits for resident token prefixes and immutable state payloads.
#[derive(Clone, Debug)]
pub struct CacheConfig {
    /// Maximum sum of token counts across resident entries.
    pub capacity_tokens: usize,
    /// Maximum sum of token counts resident for one tenant.
    pub per_tenant_quota_tokens: usize,
    /// Maximum bytes held by unique resident payload blocks.
    pub capacity_bytes: usize,
    /// Maximum unique payload bytes resident for one tenant.
    pub per_tenant_quota_bytes: usize,
    /// Maximum number of entries in the protected LRU segment.
    pub protected_capacity: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            capacity_tokens: 65_536,
            per_tenant_quota_tokens: 16_384,
            capacity_bytes: 256 * 1024 * 1024,
            per_tenant_quota_bytes: 64 * 1024 * 1024,
            protected_capacity: 1_024,
        }
    }
}

/// Errors produced when an insertion cannot be admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError {
    InvalidConfig(&'static str),
    EmptyTokenSequence,
    EntryExceedsLimit { tokens: usize, bytes: usize },
    PinnedEntry,
    PinnedCapacity,
}

impl fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(formatter, "invalid cache config: {message}"),
            Self::EmptyTokenSequence => formatter.write_str("token sequence must not be empty"),
            Self::EntryExceedsLimit { tokens, bytes } => write!(
                formatter,
                "entry size ({tokens} tokens, {bytes} bytes) exceeds a cache quota"
            ),
            Self::PinnedEntry => formatter.write_str("cannot replace a pinned entry"),
            Self::PinnedCapacity => {
                formatter.write_str("pinned entries prevent the cache from meeting its limits")
            }
        }
    }
}

impl std::error::Error for CacheError {}

/// The outcome of a successful insertion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InsertOutcome {
    pub evicted_entries: usize,
    /// True when an identical immutable payload block was already resident for
    /// the same tenant.
    pub reused_block: bool,
}

/// Immutable state retained by the cache and any outstanding hit leases.
#[derive(Debug)]
pub struct CacheBlock {
    bytes: Arc<[u8]>,
    fingerprint: u64,
}

impl CacheBlock {
    /// Returns the immutable serialized state bytes.
    pub fn data(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns a stable non-cryptographic fingerprint of the payload.
    ///
    /// The fingerprint is only a lookup accelerator. The cache also compares
    /// full payload bytes before reusing a block.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
}

/// A longest-prefix match with an owning reference to the immutable block.
#[derive(Clone, Debug)]
pub struct CacheHit {
    pub matched_tokens: usize,
    pub block: Arc<CacheBlock>,
}

/// Counts of entries removed by each eviction path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvictionCauses {
    pub ttl: u64,
    pub tenant_quota: u64,
    pub capacity: u64,
}

/// Snapshot of cache behavior and resident payload accounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub resident_tokens: usize,
    pub resident_entries: usize,
    pub resident_payload_bytes: usize,
    /// Unique payload allocations referenced by at least two resident entries.
    pub shared_payload_bytes: usize,
    /// Unique payload allocations referenced by exactly one resident entry.
    pub private_payload_bytes: usize,
    pub eviction_causes: EvictionCauses,
    /// Defensive counter. Tenant-specific trie roots make this invariant zero.
    pub tenant_isolation_violations: u64,
}

/// Concurrent tenant-isolated prefix cache.
pub struct PrefixCache {
    config: CacheConfig,
    inner: RwLock<Inner>,
    interned: Mutex<InternedBlocks>,
    intern_calls: AtomicU64,
    protected_count: AtomicUsize,
    clock: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    isolation_violations: AtomicU64,
}

struct Inner {
    roots: BTreeMap<String, TrieNode>,
    entries: BTreeMap<u64, Arc<Entry>>,
    next_entry_id: u64,
    resident_tokens: usize,
    tenant_tokens: BTreeMap<String, usize>,
    expirations: BTreeMap<(Instant, u64), ()>,
    payload_usage: HashMap<usize, ResidentPayload>,
    resident_payload_bytes: usize,
    tenant_payload_bytes: BTreeMap<String, usize>,
    eviction_causes: EvictionCauses,
}

#[derive(Default)]
struct TrieNode {
    children: BTreeMap<u32, TrieNode>,
    entry_id: Option<u64>,
}

struct Entry {
    id: u64,
    tenant: String,
    tokens: Vec<u32>,
    block: Arc<CacheBlock>,
    expires_at: Option<Instant>,
    pinned: AtomicBool,
    last_access: AtomicU64,
    segment: AtomicU8,
}

#[derive(Default)]
struct UsageLedger {
    resident_tokens: usize,
    tenant_tokens: BTreeMap<String, usize>,
    payloads: HashMap<usize, PayloadUse>,
    resident_payload_bytes: usize,
    tenant_payload_bytes: BTreeMap<String, usize>,
}

struct PayloadUse {
    bytes: usize,
    entries: usize,
    tenants: BTreeMap<String, usize>,
}

struct ResidentPayload {
    bytes: usize,
    entries: usize,
    tenant_entries: BTreeMap<String, usize>,
}

impl PrefixCache {
    /// Creates an empty cache, validating that both global capacities are usable.
    pub fn new(config: CacheConfig) -> Result<Self, CacheError> {
        if config.capacity_tokens == 0 {
            return Err(CacheError::InvalidConfig(
                "capacity_tokens must be positive",
            ));
        }
        if config.per_tenant_quota_tokens == 0 {
            return Err(CacheError::InvalidConfig(
                "per_tenant_quota_tokens must be positive",
            ));
        }
        if config.capacity_bytes == 0 {
            return Err(CacheError::InvalidConfig("capacity_bytes must be positive"));
        }
        if config.per_tenant_quota_bytes == 0 {
            return Err(CacheError::InvalidConfig(
                "per_tenant_quota_bytes must be positive",
            ));
        }

        Ok(Self {
            config,
            inner: RwLock::new(Inner {
                roots: BTreeMap::new(),
                entries: BTreeMap::new(),
                next_entry_id: 1,
                resident_tokens: 0,
                tenant_tokens: BTreeMap::new(),
                expirations: BTreeMap::new(),
                payload_usage: HashMap::new(),
                resident_payload_bytes: 0,
                tenant_payload_bytes: BTreeMap::new(),
                eviction_causes: EvictionCauses::default(),
            }),
            interned: Mutex::new(HashMap::new()),
            intern_calls: AtomicU64::new(0),
            protected_count: AtomicUsize::new(0),
            clock: AtomicU64::new(1),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            isolation_violations: AtomicU64::new(0),
        })
    }

    /// Inserts a reusable state for a token sequence.
    ///
    /// Resident token and unique payload-byte quotas are enforced before the
    /// insertion commits. Pinned entries are skipped during eviction. Replacing
    /// an existing pinned entry requires unpinning it first.
    pub fn insert(
        &self,
        tenant: &str,
        tokens: &[u32],
        state: Vec<u8>,
        ttl: Option<Duration>,
        pinned: bool,
    ) -> Result<InsertOutcome, CacheError> {
        if tokens.is_empty() {
            return Err(CacheError::EmptyTokenSequence);
        }
        if tokens.len() > self.config.capacity_tokens
            || tokens.len() > self.config.per_tenant_quota_tokens
            || state.len() > self.config.capacity_bytes
            || state.len() > self.config.per_tenant_quota_bytes
        {
            return Err(CacheError::EntryExceedsLimit {
                tokens: tokens.len(),
                bytes: state.len(),
            });
        }

        let (block, reused_block) = self.intern_block(tenant, state);
        let mut inner = write_lock(&self.inner);
        let now = Instant::now();
        self.expire_entries(&mut inner, now);

        let previous_id = find_entry_id(&inner, tenant, tokens);
        if let Some(id) = previous_id {
            if inner
                .entries
                .get(&id)
                .is_some_and(|entry| entry.pinned.load(Ordering::Relaxed))
            {
                return Err(CacheError::PinnedEntry);
            }
        }

        let mut planned = Vec::new();

        if projected_usage_exceeds_limits(
            &inner,
            previous_id,
            tenant,
            tokens.len(),
            &block,
            &self.config,
        ) {
            self.rebalance_protected(&inner);
            let mut ledger = UsageLedger::from_entries(
                inner
                    .entries
                    .values()
                    .filter(|entry| Some(entry.id) != previous_id),
            );
            ledger.add(tenant, tokens.len(), &block);
            let mut candidates = eviction_order(&inner, previous_id);

            while ledger.tenant_over_limit(
                tenant,
                self.config.per_tenant_quota_tokens,
                self.config.per_tenant_quota_bytes,
            ) {
                let Some(position) = candidates.iter().position(|id| {
                    inner
                        .entries
                        .get(id)
                        .is_some_and(|entry| entry.tenant == tenant)
                }) else {
                    return Err(CacheError::PinnedCapacity);
                };
                let id = candidates.remove(position);
                let entry = inner.entries.get(&id).expect("candidate remains resident");
                if entry.pinned.load(Ordering::Relaxed) {
                    continue;
                }
                ledger.remove(&entry.tenant, entry.tokens.len(), &entry.block);
                planned.push((id, EvictionKind::TenantQuota));
            }

            while ledger.over_global_limit(self.config.capacity_tokens, self.config.capacity_bytes)
            {
                let Some(id) = candidates.first().copied() else {
                    return Err(CacheError::PinnedCapacity);
                };
                candidates.remove(0);
                let entry = inner.entries.get(&id).expect("candidate remains resident");
                if entry.pinned.load(Ordering::Relaxed) {
                    continue;
                }
                ledger.remove(&entry.tenant, entry.tokens.len(), &entry.block);
                planned.push((id, EvictionKind::Capacity));
            }
        }

        let mut evicted_entries = 0;
        for (id, kind) in planned {
            if remove_entry(&mut inner, id, &self.protected_count) {
                evicted_entries += 1;
                match kind {
                    EvictionKind::TenantQuota => inner.eviction_causes.tenant_quota += 1,
                    EvictionKind::Capacity => inner.eviction_causes.capacity += 1,
                }
            }
        }
        if let Some(id) = previous_id {
            remove_entry(&mut inner, id, &self.protected_count);
        }

        let id = inner.next_entry_id;
        inner.next_entry_id = inner.next_entry_id.wrapping_add(1).max(1);
        let access = self.clock.fetch_add(1, Ordering::Relaxed);
        let expires_at = ttl.and_then(|duration| now.checked_add(duration));
        let entry = Arc::new(Entry {
            id,
            tenant: tenant.to_owned(),
            tokens: tokens.to_vec(),
            block,
            expires_at,
            pinned: AtomicBool::new(pinned),
            last_access: AtomicU64::new(access),
            segment: AtomicU8::new(PROBATION),
        });
        insert_trie_entry(&mut inner, tenant, tokens, id);
        add_resident_usage(&mut inner, tenant, tokens.len(), &entry.block);
        if let Some(expiration) = expires_at {
            inner.expirations.insert((expiration, id), ());
        }
        inner.entries.insert(id, entry);

        Ok(InsertOutcome {
            evicted_entries,
            reused_block,
        })
    }

    /// Returns the longest resident prefix of `tokens` for `tenant`.
    ///
    /// Trie traversal uses a shared lock. Hits only update atomic recency and
    /// segment metadata, allowing concurrent readers to proceed together.
    pub fn lookup(&self, tenant: &str, tokens: &[u32]) -> Option<CacheHit> {
        {
            let inner = read_lock(&self.inner);
            let now = Instant::now();
            let found = inner.roots.get(tenant).and_then(|root| {
                let mut node = root;
                let mut best: Option<(Arc<Entry>, usize)> = node
                    .entry_id
                    .and_then(|id| inner.entries.get(&id))
                    .filter(|entry| is_live(entry, now))
                    .cloned()
                    .map(|entry| (entry, 0));

                for (depth, token) in tokens.iter().enumerate() {
                    let Some(next) = node.children.get(token) else {
                        break;
                    };
                    node = next;
                    if let Some(entry) = node
                        .entry_id
                        .and_then(|id| inner.entries.get(&id))
                        .filter(|entry| is_live(entry, now))
                    {
                        best = Some((Arc::clone(entry), depth + 1));
                    }
                }
                best
            });

            let Some((entry, matched_tokens)) = found else {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            };
            if entry.tenant != tenant {
                self.isolation_violations.fetch_add(1, Ordering::Relaxed);
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }

            let access = self.clock.fetch_add(1, Ordering::Relaxed);
            entry.last_access.fetch_max(access, Ordering::Relaxed);
            if self.config.protected_capacity > 0
                && entry
                    .segment
                    .compare_exchange(PROBATION, PROTECTED, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                self.protected_count.fetch_add(1, Ordering::Relaxed);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
            Some(CacheHit {
                matched_tokens,
                block: Arc::clone(&entry.block),
            })
        }
    }

    /// Pins or unpins an exact resident sequence. Returns false if it is absent
    /// or expired.
    pub fn set_pinned(&self, tenant: &str, tokens: &[u32], pinned: bool) -> bool {
        let inner = write_lock(&self.inner);
        let now = Instant::now();
        let Some(id) = find_entry_id(&inner, tenant, tokens) else {
            return false;
        };
        let Some(entry) = inner.entries.get(&id) else {
            return false;
        };
        if !is_live(entry, now) {
            return false;
        }
        entry.pinned.store(pinned, Ordering::Relaxed);
        true
    }

    /// Returns a consistent accounting snapshot, collecting expired entries.
    pub fn stats(&self) -> CacheStats {
        let mut inner = write_lock(&self.inner);
        self.expire_entries(&mut inner, Instant::now());
        let mut shared_payload_bytes = 0;
        let mut private_payload_bytes = 0;
        for payload in inner.payload_usage.values() {
            if payload.entries > 1 {
                shared_payload_bytes += payload.bytes;
            } else {
                private_payload_bytes += payload.bytes;
            }
        }
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            resident_tokens: inner.resident_tokens,
            resident_entries: inner.entries.len(),
            resident_payload_bytes: inner.resident_payload_bytes,
            shared_payload_bytes,
            private_payload_bytes,
            eviction_causes: inner.eviction_causes,
            tenant_isolation_violations: self.isolation_violations.load(Ordering::Relaxed),
        }
    }

    fn intern_block(&self, tenant: &str, state: Vec<u8>) -> (Arc<CacheBlock>, bool) {
        let fingerprint = fingerprint(&state);
        let mut interned = mutex_lock(&self.interned);
        if self
            .intern_calls
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(256)
        {
            interned.retain(|_, bucket| {
                bucket.retain(|weak| weak.strong_count() > 0);
                !bucket.is_empty()
            });
        }
        let bucket = interned
            .entry((tenant.to_owned(), fingerprint))
            .or_default();
        intern_into_bucket(bucket, state, fingerprint)
    }

    fn expire_entries(&self, inner: &mut Inner, now: Instant) {
        let expired: Vec<u64> = inner
            .expirations
            .range(..=(now, u64::MAX))
            .map(|((_, id), _)| *id)
            .collect();
        for id in expired {
            if remove_entry(inner, id, &self.protected_count) {
                inner.eviction_causes.ttl += 1;
            }
        }
    }

    fn rebalance_protected(&self, inner: &Inner) {
        if self.protected_count.load(Ordering::Relaxed) <= self.config.protected_capacity {
            return;
        }
        let mut protected: Vec<&Arc<Entry>> = inner
            .entries
            .values()
            .filter(|entry| entry.segment.load(Ordering::Relaxed) == PROTECTED)
            .collect();
        if protected.len() <= self.config.protected_capacity {
            return;
        }
        protected.sort_by_key(|entry| (entry.last_access.load(Ordering::Relaxed), entry.id));
        let demote = protected.len() - self.config.protected_capacity;
        for entry in protected.into_iter().take(demote) {
            entry.segment.store(PROBATION, Ordering::Relaxed);
        }
        self.protected_count
            .store(self.config.protected_capacity, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
enum EvictionKind {
    TenantQuota,
    Capacity,
}

impl UsageLedger {
    fn from_entries<'a>(entries: impl Iterator<Item = &'a Arc<Entry>>) -> Self {
        let mut ledger = Self::default();
        for entry in entries {
            ledger.add(&entry.tenant, entry.tokens.len(), &entry.block);
        }
        ledger
    }

    fn add(&mut self, tenant: &str, tokens: usize, block: &CacheBlock) {
        self.resident_tokens += tokens;
        *self.tenant_tokens.entry(tenant.to_owned()).or_default() += tokens;
        let pointer = block as *const CacheBlock as usize;
        let payload = self.payloads.entry(pointer).or_insert_with(|| {
            self.resident_payload_bytes += block.data().len();
            PayloadUse {
                bytes: block.data().len(),
                entries: 0,
                tenants: BTreeMap::new(),
            }
        });
        payload.entries += 1;
        let tenant_references = payload.tenants.entry(tenant.to_owned()).or_default();
        if *tenant_references == 0 {
            *self
                .tenant_payload_bytes
                .entry(tenant.to_owned())
                .or_default() += payload.bytes;
        }
        *tenant_references += 1;
    }

    fn remove(&mut self, tenant: &str, tokens: usize, block: &CacheBlock) {
        self.resident_tokens -= tokens;
        decrement(&mut self.tenant_tokens, tenant, tokens);
        let pointer = block as *const CacheBlock as usize;
        let remove_payload = if let Some(payload) = self.payloads.get_mut(&pointer) {
            payload.entries -= 1;
            let tenant_references = payload
                .tenants
                .get_mut(tenant)
                .expect("tenant payload reference exists");
            *tenant_references -= 1;
            if *tenant_references == 0 {
                payload.tenants.remove(tenant);
                decrement(&mut self.tenant_payload_bytes, tenant, payload.bytes);
            }
            payload.entries == 0
        } else {
            false
        };
        if remove_payload {
            let payload = self.payloads.remove(&pointer).expect("payload exists");
            self.resident_payload_bytes -= payload.bytes;
        }
    }

    fn tenant_over_limit(&self, tenant: &str, token_limit: usize, byte_limit: usize) -> bool {
        self.tenant_tokens.get(tenant).copied().unwrap_or(0) > token_limit
            || self.tenant_payload_bytes.get(tenant).copied().unwrap_or(0) > byte_limit
    }

    fn over_global_limit(&self, token_limit: usize, byte_limit: usize) -> bool {
        self.resident_tokens > token_limit || self.resident_payload_bytes > byte_limit
    }
}

fn projected_usage_exceeds_limits(
    inner: &Inner,
    previous_id: Option<u64>,
    tenant: &str,
    tokens: usize,
    block: &CacheBlock,
    config: &CacheConfig,
) -> bool {
    let previous = previous_id.and_then(|id| inner.entries.get(&id));
    let mut resident_tokens = inner.resident_tokens;
    let mut tenant_tokens = inner.tenant_tokens.get(tenant).copied().unwrap_or(0);
    let mut resident_payload_bytes = inner.resident_payload_bytes;
    let mut tenant_payload_bytes = inner.tenant_payload_bytes.get(tenant).copied().unwrap_or(0);

    if let Some(previous) = previous {
        resident_tokens -= previous.tokens.len();
        tenant_tokens -= previous.tokens.len();
        let previous_pointer = Arc::as_ptr(&previous.block) as usize;
        let payload = inner
            .payload_usage
            .get(&previous_pointer)
            .expect("resident payload accounting exists");
        if payload.entries == 1 {
            resident_payload_bytes -= payload.bytes;
        }
        if payload.tenant_entries.get(tenant) == Some(&1) {
            tenant_payload_bytes -= payload.bytes;
        }
    }

    resident_tokens += tokens;
    tenant_tokens += tokens;

    let block_pointer = block as *const CacheBlock as usize;
    let same_as_previous =
        previous.is_some_and(|previous| Arc::as_ptr(&previous.block) as usize == block_pointer);
    if !same_as_previous {
        if let Some(payload) = inner.payload_usage.get(&block_pointer) {
            if !payload.tenant_entries.contains_key(tenant) {
                tenant_payload_bytes += payload.bytes;
            }
        } else {
            resident_payload_bytes += block.data().len();
            tenant_payload_bytes += block.data().len();
        }
    }

    tenant_tokens > config.per_tenant_quota_tokens
        || tenant_payload_bytes > config.per_tenant_quota_bytes
        || resident_tokens > config.capacity_tokens
        || resident_payload_bytes > config.capacity_bytes
}

fn add_resident_usage(inner: &mut Inner, tenant: &str, tokens: usize, block: &CacheBlock) {
    inner.resident_tokens += tokens;
    *inner.tenant_tokens.entry(tenant.to_owned()).or_default() += tokens;
    let pointer = block as *const CacheBlock as usize;
    if !inner.payload_usage.contains_key(&pointer) {
        inner.resident_payload_bytes += block.data().len();
        inner.payload_usage.insert(
            pointer,
            ResidentPayload {
                bytes: block.data().len(),
                entries: 0,
                tenant_entries: BTreeMap::new(),
            },
        );
    }
    let (is_first_tenant_reference, payload_bytes) = {
        let payload = inner
            .payload_usage
            .get(&pointer)
            .expect("payload usage was inserted");
        (!payload.tenant_entries.contains_key(tenant), payload.bytes)
    };
    if is_first_tenant_reference {
        *inner
            .tenant_payload_bytes
            .entry(tenant.to_owned())
            .or_default() += payload_bytes;
    }
    let payload = inner
        .payload_usage
        .get_mut(&pointer)
        .expect("payload usage was inserted");
    let tenant_entries = payload.tenant_entries.entry(tenant.to_owned()).or_default();
    *tenant_entries += 1;
    payload.entries += 1;
}

fn decrement(map: &mut BTreeMap<String, usize>, key: &str, amount: usize) {
    let Some(value) = map.get_mut(key) else {
        return;
    };
    *value -= amount;
    if *value == 0 {
        map.remove(key);
    }
}

fn eviction_order(inner: &Inner, excluded_id: Option<u64>) -> Vec<u64> {
    let mut candidates: Vec<&Arc<Entry>> = inner
        .entries
        .values()
        .filter(|entry| Some(entry.id) != excluded_id)
        .collect();
    candidates.sort_by_key(|entry| {
        (
            entry.segment.load(Ordering::Relaxed),
            entry.last_access.load(Ordering::Relaxed),
            entry.id,
        )
    });
    candidates.into_iter().map(|entry| entry.id).collect()
}

fn find_entry_id(inner: &Inner, tenant: &str, tokens: &[u32]) -> Option<u64> {
    let mut node = inner.roots.get(tenant)?;
    for token in tokens {
        node = node.children.get(token)?;
    }
    node.entry_id
}

fn insert_trie_entry(inner: &mut Inner, tenant: &str, tokens: &[u32], entry_id: u64) {
    let mut node = inner.roots.entry(tenant.to_owned()).or_default();
    for token in tokens {
        node = node.children.entry(*token).or_default();
    }
    node.entry_id = Some(entry_id);
}

fn remove_entry(inner: &mut Inner, entry_id: u64, protected_count: &AtomicUsize) -> bool {
    let Some(entry) = inner.entries.remove(&entry_id) else {
        return false;
    };
    if entry.segment.load(Ordering::Relaxed) == PROTECTED {
        protected_count.fetch_sub(1, Ordering::Relaxed);
    }
    inner.resident_tokens -= entry.tokens.len();
    decrement(&mut inner.tenant_tokens, &entry.tenant, entry.tokens.len());
    if let Some(expiration) = entry.expires_at {
        inner.expirations.remove(&(expiration, entry_id));
    }
    let pointer = Arc::as_ptr(&entry.block) as usize;
    let (tenant_bytes_to_remove, global_bytes_to_remove, remove_payload) = {
        let payload = inner
            .payload_usage
            .get_mut(&pointer)
            .expect("resident payload accounting exists");
        payload.entries -= 1;
        let tenant_references = payload
            .tenant_entries
            .get_mut(&entry.tenant)
            .expect("tenant payload accounting exists");
        *tenant_references -= 1;
        let tenant_empty = *tenant_references == 0;
        if tenant_empty {
            payload.tenant_entries.remove(&entry.tenant);
        }
        let payload_empty = payload.entries == 0;
        (
            tenant_empty.then_some(payload.bytes),
            payload_empty.then_some(payload.bytes),
            payload_empty,
        )
    };
    if let Some(bytes) = tenant_bytes_to_remove {
        decrement(&mut inner.tenant_payload_bytes, &entry.tenant, bytes);
    }
    if let Some(bytes) = global_bytes_to_remove {
        inner.resident_payload_bytes -= bytes;
    }
    if remove_payload {
        inner.payload_usage.remove(&pointer);
    }
    if let Some(root) = inner.roots.get_mut(&entry.tenant) {
        remove_trie_path(root, &entry.tokens, 0, entry_id);
        if root.entry_id.is_none() && root.children.is_empty() {
            inner.roots.remove(&entry.tenant);
        }
    }
    true
}

fn remove_trie_path(node: &mut TrieNode, tokens: &[u32], depth: usize, entry_id: u64) {
    if depth == tokens.len() {
        if node.entry_id == Some(entry_id) {
            node.entry_id = None;
        }
        return;
    }
    let token = tokens[depth];
    let Some(child) = node.children.get_mut(&token) else {
        return;
    };
    remove_trie_path(child, tokens, depth + 1, entry_id);
    if child.entry_id.is_none() && child.children.is_empty() {
        node.children.remove(&token);
    }
}

fn is_live(entry: &Entry, now: Instant) -> bool {
    entry.expires_at.is_none_or(|expiration| expiration > now)
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^ (bytes.len() as u64).rotate_left(17)
}

fn intern_into_bucket(
    bucket: &mut Vec<Weak<CacheBlock>>,
    state: Vec<u8>,
    fingerprint: u64,
) -> (Arc<CacheBlock>, bool) {
    bucket.retain(|weak| weak.strong_count() > 0);
    for candidate in bucket.iter().filter_map(Weak::upgrade) {
        if candidate.data() == state.as_slice() {
            return (candidate, true);
        }
    }
    let block = Arc::new(CacheBlock {
        bytes: Arc::from(state),
        fingerprint,
    });
    bucket.push(Arc::downgrade(&block));
    (block, false)
}

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn mutex_lock<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{intern_into_bucket, CacheBlock};
    use std::sync::{Arc, Weak};

    #[test]
    fn fingerprint_collisions_do_not_alias_distinct_payloads() {
        let mut bucket: Vec<Weak<CacheBlock>> = Vec::new();
        let (first, first_reused) = intern_into_bucket(&mut bucket, vec![1, 2], 7);
        let (collision, collision_reused) = intern_into_bucket(&mut bucket, vec![1, 3], 7);
        let (same, same_reused) = intern_into_bucket(&mut bucket, vec![1, 2], 7);

        assert!(!first_reused);
        assert!(!collision_reused);
        assert!(same_reused);
        assert!(!Arc::ptr_eq(&first, &collision));
        assert!(Arc::ptr_eq(&first, &same));
        assert_eq!(first.data(), &[1, 2]);
        assert_eq!(collision.data(), &[1, 3]);
    }
}
