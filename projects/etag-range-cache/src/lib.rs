mod origin;

use bytes::Bytes;
use origin::{OriginError, OriginMetadata};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, Semaphore};

#[derive(Clone, Debug)]
pub struct CacheConfig {
    pub block_size: usize,
    pub max_cache_bytes: usize,
    pub max_request_bytes: usize,
    pub max_concurrent_fetches: usize,
    pub coalesce_delay: Duration,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            block_size: 64 * 1024,
            max_cache_bytes: 64 * 1024 * 1024,
            max_request_bytes: 16 * 1024 * 1024,
            max_concurrent_fetches: 16,
            coalesce_delay: Duration::from_millis(2),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheError {
    InvalidConfig(String),
    InvalidRange,
    RequestTooLarge,
    RangeOutOfBounds,
    VersionChanged,
    Origin(String),
    Internal(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => {
                write!(formatter, "invalid cache configuration: {message}")
            }
            Self::InvalidRange => {
                formatter.write_str("range must be non-empty and use an exclusive end")
            }
            Self::RequestTooLarge => {
                formatter.write_str("requested range exceeds the configured request-size limit")
            }
            Self::RangeOutOfBounds => {
                formatter.write_str("requested range extends beyond the current object length")
            }
            Self::VersionChanged => {
                formatter.write_str("origin object version changed during the request")
            }
            Self::Origin(message) => write!(formatter, "origin request failed: {message}"),
            Self::Internal(message) => write!(formatter, "cache coordination failed: {message}"),
        }
    }
}

impl std::error::Error for CacheError {}

#[derive(Clone, Debug)]
pub struct CachedRange {
    pub bytes: Bytes,
    pub etag: String,
    pub object_len: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub range_fetches: u64,
    pub cached_blocks: u64,
    pub coalesced_blocks: u64,
}

type SharedBlock = Arc<[u8]>;
type FlightResult = Result<SharedBlock, Arc<str>>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BlockKey {
    url: String,
    etag: String,
    index: u64,
}

struct Flight {
    sender: watch::Sender<Option<FlightResult>>,
}

struct FlightEntry {
    flight: Arc<Flight>,
    started: bool,
}

#[derive(Clone)]
struct Version {
    etag: String,
    len: u64,
}

#[derive(Default)]
struct State {
    versions: HashMap<String, Version>,
    blocks: HashMap<BlockKey, SharedBlock>,
    lru: VecDeque<BlockKey>,
    cache_bytes: usize,
    flights: HashMap<BlockKey, FlightEntry>,
}

struct Inner {
    config: CacheConfig,
    client: reqwest::Client,
    state: Mutex<State>,
    fetch_slots: Arc<Semaphore>,
    range_fetches: AtomicU64,
    cached_blocks: AtomicU64,
    coalesced_blocks: AtomicU64,
}

#[derive(Clone)]
pub struct RangeCache {
    inner: Arc<Inner>,
}

impl RangeCache {
    pub fn new(config: CacheConfig) -> Result<Self, CacheError> {
        if config.block_size == 0 {
            return Err(CacheError::InvalidConfig(
                "block_size must be greater than zero".into(),
            ));
        }
        if config.max_cache_bytes == 0 {
            return Err(CacheError::InvalidConfig(
                "max_cache_bytes must be greater than zero".into(),
            ));
        }
        if config.max_request_bytes == 0 || config.block_size > config.max_request_bytes {
            return Err(CacheError::InvalidConfig(
                "max_request_bytes must be at least one block".into(),
            ));
        }
        if config.max_concurrent_fetches == 0 {
            return Err(CacheError::InvalidConfig(
                "max_concurrent_fetches must be greater than zero".into(),
            ));
        }

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| CacheError::InvalidConfig(error.to_string()))?;

        Ok(Self {
            inner: Arc::new(Inner {
                fetch_slots: Arc::new(Semaphore::new(config.max_concurrent_fetches)),
                config,
                client,
                state: Mutex::new(State::default()),
                range_fetches: AtomicU64::new(0),
                cached_blocks: AtomicU64::new(0),
                coalesced_blocks: AtomicU64::new(0),
            }),
        })
    }

    /// Return bytes for the half-open interval `range`, pinned to one strong ETag.
    pub async fn get(&self, url: &str, range: Range<u64>) -> Result<CachedRange, CacheError> {
        if range.start >= range.end {
            return Err(CacheError::InvalidRange);
        }
        let request_len = range.end - range.start;
        if request_len > self.inner.config.max_request_bytes as u64 {
            return Err(CacheError::RequestTooLarge);
        }

        let metadata_permit = self
            .inner
            .fetch_slots
            .acquire()
            .await
            .map_err(|_| CacheError::Internal("origin request limiter was closed".into()))?;
        let metadata = origin::metadata(&self.inner.client, url)
            .await
            .map_err(map_origin_error)?;
        drop(metadata_permit);
        if range.end > metadata.len {
            return Err(CacheError::RangeOutOfBounds);
        }

        let object_url = url.to_owned();
        let object = ObjectVersion {
            url: object_url.clone(),
            metadata: metadata.clone(),
        };
        let block_size = self.inner.config.block_size as u64;
        let first_block = range.start / block_size;
        let last_block = (range.end - 1) / block_size;
        let mut blocks = Vec::with_capacity((last_block - first_block + 1) as usize);
        let mut new_flights = false;

        {
            let mut state = self.inner.state.lock().await;
            update_version(&mut state, &object_url, &metadata)?;

            for index in first_block..=last_block {
                let key = BlockKey {
                    url: object_url.clone(),
                    etag: metadata.etag.clone(),
                    index,
                };
                if let Some(bytes) = get_cached_block(&mut state, &key) {
                    self.inner.cached_blocks.fetch_add(1, Ordering::Relaxed);
                    blocks.push(BlockSource::Ready(bytes));
                } else if let Some(entry) = state.flights.get(&key) {
                    self.inner.coalesced_blocks.fetch_add(1, Ordering::Relaxed);
                    blocks.push(BlockSource::Waiting(entry.flight.sender.subscribe()));
                } else {
                    let (sender, receiver) = watch::channel(None);
                    state.flights.insert(
                        key.clone(),
                        FlightEntry {
                            flight: Arc::new(Flight { sender }),
                            started: false,
                        },
                    );
                    new_flights = true;
                    blocks.push(BlockSource::Waiting(receiver));
                }
            }
        }

        if new_flights {
            let inner = self.inner.clone();
            let scheduled_object = object.clone();
            tokio::spawn(async move {
                if !inner.config.coalesce_delay.is_zero() {
                    tokio::time::sleep(inner.config.coalesce_delay).await;
                }
                schedule_pending(inner, scheduled_object).await;
            });
        }

        let mut resolved = Vec::with_capacity(blocks.len());
        for block in blocks {
            match block {
                BlockSource::Ready(bytes) => resolved.push(bytes),
                BlockSource::Waiting(receiver) => resolved.push(wait_for_block(receiver).await?),
            }
        }

        let requested_len =
            usize::try_from(request_len).map_err(|_| CacheError::RequestTooLarge)?;
        let mut result = Vec::with_capacity(requested_len);
        for (offset, bytes) in resolved.iter().enumerate() {
            let index = first_block + offset as u64;
            let block_start = index * block_size;
            let copy_start = range.start.saturating_sub(block_start) as usize;
            let copy_end = (range
                .end
                .min(block_start.saturating_add(bytes.len() as u64))
                - block_start) as usize;
            if copy_start > copy_end || copy_end > bytes.len() {
                return Err(CacheError::Internal(
                    "validated block did not cover the requested range".into(),
                ));
            }
            result.extend_from_slice(&bytes[copy_start..copy_end]);
        }
        if result.len() != requested_len {
            return Err(CacheError::Internal(format!(
                "assembled {} bytes for a {requested_len}-byte request",
                result.len()
            )));
        }

        Ok(CachedRange {
            bytes: Bytes::from(result),
            etag: metadata.etag,
            object_len: metadata.len,
        })
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            range_fetches: self.inner.range_fetches.load(Ordering::Relaxed),
            cached_blocks: self.inner.cached_blocks.load(Ordering::Relaxed),
            coalesced_blocks: self.inner.coalesced_blocks.load(Ordering::Relaxed),
        }
    }
}

enum BlockSource {
    Ready(SharedBlock),
    Waiting(watch::Receiver<Option<FlightResult>>),
}

#[derive(Clone)]
struct ObjectVersion {
    url: String,
    metadata: OriginMetadata,
}

fn map_origin_error(error: OriginError) -> CacheError {
    match error {
        OriginError::VersionChanged => CacheError::VersionChanged,
        other => CacheError::Origin(other.to_string()),
    }
}

fn update_version(
    state: &mut State,
    url: &str,
    metadata: &OriginMetadata,
) -> Result<(), CacheError> {
    if let Some(current) = state.versions.get(url) {
        if current.etag == metadata.etag && current.len != metadata.len {
            return Err(CacheError::Origin(
                "origin changed object length without changing its ETag".into(),
            ));
        }
        if current.etag != metadata.etag {
            evict_url_blocks(state, url);
        }
    }
    state.versions.insert(
        url.to_owned(),
        Version {
            etag: metadata.etag.clone(),
            len: metadata.len,
        },
    );
    Ok(())
}

fn evict_url_blocks(state: &mut State, url: &str) {
    let evicted: Vec<BlockKey> = state
        .blocks
        .keys()
        .filter(|key| key.url == url)
        .cloned()
        .collect();
    for key in evicted {
        if let Some(bytes) = state.blocks.remove(&key) {
            state.cache_bytes = state.cache_bytes.saturating_sub(bytes.len());
        }
    }
    state.lru.retain(|key| key.url != url);
}

fn get_cached_block(state: &mut State, key: &BlockKey) -> Option<SharedBlock> {
    let bytes = state.blocks.get(key)?.clone();
    if let Some(position) = state.lru.iter().position(|candidate| candidate == key) {
        state.lru.remove(position);
    }
    state.lru.push_back(key.clone());
    Some(bytes)
}

fn insert_cached_block(state: &mut State, key: BlockKey, bytes: SharedBlock, budget: usize) {
    if bytes.len() > budget {
        return;
    }
    if let Some(previous) = state.blocks.remove(&key) {
        state.cache_bytes = state.cache_bytes.saturating_sub(previous.len());
    }
    if let Some(position) = state.lru.iter().position(|candidate| candidate == &key) {
        state.lru.remove(position);
    }
    while state.cache_bytes.saturating_add(bytes.len()) > budget {
        let Some(oldest) = state.lru.pop_front() else {
            break;
        };
        if let Some(evicted) = state.blocks.remove(&oldest) {
            state.cache_bytes = state.cache_bytes.saturating_sub(evicted.len());
        }
    }
    state.cache_bytes += bytes.len();
    state.blocks.insert(key.clone(), bytes);
    state.lru.push_back(key);
}

async fn wait_for_block(
    mut receiver: watch::Receiver<Option<FlightResult>>,
) -> Result<SharedBlock, CacheError> {
    loop {
        if let Some(result) = receiver.borrow().clone() {
            return result.map_err(|error| match error.as_ref() {
                "version changed" => CacheError::VersionChanged,
                other => CacheError::Origin(other.to_owned()),
            });
        }
        receiver.changed().await.map_err(|_| {
            CacheError::Internal("shared fetch ended without publishing a result".into())
        })?;
    }
}

async fn schedule_pending(inner: Arc<Inner>, object: ObjectVersion) {
    let url = object.url.clone();
    let etag = object.metadata.etag.clone();
    let pending = {
        let mut state = inner.state.lock().await;
        let mut indexes: Vec<u64> = state
            .flights
            .iter()
            .filter_map(|(key, entry)| {
                (key.url == url && key.etag == etag && !entry.started).then_some(key.index)
            })
            .collect();
        indexes.sort_unstable();
        indexes.dedup();
        let max_blocks = (inner.config.max_request_bytes / inner.config.block_size).max(1) as u64;
        let mut groups = Vec::new();
        let mut start = None;
        let mut previous = 0;
        for index in indexes {
            let continues = start.is_some()
                && index == previous + 1
                && index - start.unwrap_or(index) < max_blocks;
            if !continues {
                if let Some(group_start) = start.replace(index) {
                    groups.push(group_start..previous + 1);
                }
            }
            if start.is_none() {
                start = Some(index);
            }
            previous = index;
        }
        if let Some(group_start) = start {
            groups.push(group_start..previous + 1);
        }

        let mut flights = Vec::new();
        for group in groups {
            let mut group_flights = Vec::new();
            for index in group.clone() {
                let key = BlockKey {
                    url: url.clone(),
                    etag: etag.clone(),
                    index,
                };
                if let Some(entry) = state.flights.get_mut(&key) {
                    if !entry.started {
                        entry.started = true;
                        group_flights.push((key, entry.flight.clone()));
                    }
                }
            }
            if !group_flights.is_empty() {
                flights.push(group_flights);
            }
        }
        flights
    };

    for group in pending {
        let inner = inner.clone();
        let object = object.clone();
        tokio::spawn(async move {
            execute_group(inner, object, group).await;
        });
    }
}

async fn execute_group(
    inner: Arc<Inner>,
    object: ObjectVersion,
    group: Vec<(BlockKey, Arc<Flight>)>,
) {
    let permit = match inner.fetch_slots.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => {
            publish_group_error(&inner, &group, "fetch limiter was closed").await;
            return;
        }
    };
    inner.range_fetches.fetch_add(1, Ordering::Relaxed);
    let first = group.first().map(|(key, _)| key.index).unwrap_or(0);
    let last = group.last().map(|(key, _)| key.index).unwrap_or(first);
    let block_size = inner.config.block_size as u64;
    let range_end = last
        .saturating_add(1)
        .saturating_mul(block_size)
        .min(object.metadata.len);
    let range = first * block_size..range_end;
    let result = origin::fetch_range(&inner.client, &object.url, &object.metadata, range.clone())
        .await
        .map_err(|error| match error {
            OriginError::VersionChanged => Arc::<str>::from("version changed"),
            other => Arc::<str>::from(other.to_string()),
        });
    drop(permit);

    match result {
        Ok(bytes) => {
            let mut pieces = Vec::with_capacity(group.len());
            let mut valid = true;
            for (key, _) in &group {
                let start = (key.index * block_size - range.start) as usize;
                let block_len = block_size.min(range.end - key.index * block_size) as usize;
                let end = start + block_len;
                if end > bytes.len() || start > end {
                    valid = false;
                    break;
                }
                pieces.push((key.clone(), Arc::<[u8]>::from(&bytes[start..end])));
            }
            if !valid {
                publish_group_error(
                    &inner,
                    &group,
                    "validated origin range could not be split into blocks",
                )
                .await;
                return;
            }

            let mut state = inner.state.lock().await;
            let current_matches = state.versions.get(&object.url).is_some_and(|version| {
                version.etag == object.metadata.etag && version.len == object.metadata.len
            });
            for ((key, flight), (_, bytes)) in group.iter().zip(pieces.into_iter()) {
                if current_matches {
                    insert_cached_block(
                        &mut state,
                        key.clone(),
                        bytes.clone(),
                        inner.config.max_cache_bytes,
                    );
                }
                state.flights.remove(key);
                flight.sender.send_replace(Some(Ok(bytes)));
            }
        }
        Err(error) => publish_group_error(&inner, &group, &error).await,
    }
}

async fn publish_group_error(inner: &Inner, group: &[(BlockKey, Arc<Flight>)], error: &str) {
    let mut state = inner.state.lock().await;
    if error == "version changed" {
        if let Some((key, _)) = group.first() {
            let matches_current = state
                .versions
                .get(&key.url)
                .is_some_and(|version| version.etag == key.etag);
            if matches_current {
                state.versions.remove(&key.url);
                evict_url_blocks(&mut state, &key.url);
            }
        }
    }
    for (key, flight) in group {
        state.flights.remove(key);
        flight
            .sender
            .send_replace(Some(Err(Arc::<str>::from(error))));
    }
}
