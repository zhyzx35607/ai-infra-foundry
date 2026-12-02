use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::BufRead;

pub const MAX_TRACE_PAGES: usize = 1_000_000;
pub const MAX_WORKING_SET: u64 = 10_000_000;
pub const MAX_TRACE_LINE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    Clock,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Trace {
    Replay {
        pages: Vec<u64>,
    },
    ReplayWrites {
        pages: Vec<u64>,
        writes: Vec<bool>,
    },
    Synthetic {
        kind: WorkloadKind,
        working_set: u64,
        accesses: usize,
        seed: u64,
        sequential_fraction: f64,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    Sequential,
    Random,
    Mixed,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    pub cache_pages: usize,
    #[serde(default = "default_page_size")]
    pub page_size_bytes: u64,
    #[serde(default)]
    pub readahead_pages: usize,
    #[serde(default = "default_policy")]
    pub policy: Policy,
}
fn default_page_size() -> u64 {
    4096
}
fn default_policy() -> Policy {
    Policy::Lru
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Metrics {
    pub accesses: usize,
    pub hits: usize,
    pub misses: usize,
    pub hit_ratio_ppm: u64,
    pub bytes_fetched: u128,
    pub demand_bytes: u128,
    pub readahead_pages_fetched: usize,
    pub readahead_pages_useful: usize,
    pub readahead_usefulness_ppm: u64,
    pub evictions: usize,
    pub eviction_rate_ppm: u64,
    pub working_set_pages: usize,
    pub cache_pages: usize,
    pub working_set_pressure_ppm: u64,
    pub prefetched_use_ratio_ppm: u64,
    pub read_amplification_ppm: u64,
    pub writeback_events: usize,
}

#[derive(Debug)]
pub enum SimError {
    Invalid(String),
    TraceTooLarge,
    WorkingSetTooLarge,
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "{s}"),
            Self::TraceTooLarge => write!(f, "trace exceeds {MAX_TRACE_PAGES} pages"),
            Self::WorkingSetTooLarge => write!(f, "working set exceeds {MAX_WORKING_SET} pages"),
        }
    }
}
impl std::error::Error for SimError {}

#[derive(Clone, Copy)]
struct Entry {
    referenced: bool,
    prefetched: bool,
}

pub fn build_trace(trace: &Trace) -> Result<Vec<u64>, SimError> {
    match trace {
        Trace::Replay { pages } => {
            if pages.len() > MAX_TRACE_PAGES {
                return Err(SimError::TraceTooLarge);
            }
            Ok(pages.clone())
        }
        Trace::ReplayWrites { pages, writes } => {
            if pages.len() > MAX_TRACE_PAGES {
                return Err(SimError::TraceTooLarge);
            }
            if pages.len() != writes.len() {
                return Err(SimError::Invalid(
                    "writes must have one flag per page".into(),
                ));
            }
            Ok(pages.clone())
        }
        Trace::Synthetic {
            kind,
            working_set,
            accesses,
            seed,
            sequential_fraction,
        } => {
            if *working_set == 0 || *working_set > MAX_WORKING_SET {
                return Err(SimError::WorkingSetTooLarge);
            }
            if *accesses > MAX_TRACE_PAGES {
                return Err(SimError::TraceTooLarge);
            }
            if !sequential_fraction.is_finite() || !(0.0..=1.0).contains(sequential_fraction) {
                return Err(SimError::Invalid(
                    "sequential_fraction must be between 0 and 1".into(),
                ));
            }
            let mut rng = *seed;
            let mut cursor = 0_u64;
            let mut pages = Vec::with_capacity(*accesses);
            for _ in 0..*accesses {
                let roll = next_random(&mut rng);
                let sequential = matches!(kind, WorkloadKind::Sequential)
                    || (matches!(kind, WorkloadKind::Mixed)
                        && roll % 1_000_000 < (*sequential_fraction * 1_000_000.0) as u64);
                let page = if sequential {
                    let p = cursor % *working_set;
                    cursor = cursor.wrapping_add(1);
                    p
                } else {
                    next_random(&mut rng) % *working_set
                };
                pages.push(page);
            }
            Ok(pages)
        }
    }
}

/// Read one unsigned page ID per line and stop at the trace bound.
pub fn read_trace_lines<R: BufRead>(reader: R) -> Result<Vec<u64>, SimError> {
    let mut pages = Vec::new();
    let mut reader = reader;
    loop {
        if pages.len() == MAX_TRACE_PAGES {
            let available = reader
                .fill_buf()
                .map_err(|error| SimError::Invalid(format!("trace read failed: {error}")))?;
            if !available.is_empty() {
                return Err(SimError::TraceTooLarge);
            }
            return Ok(pages);
        }
        let mut line = Vec::new();
        loop {
            let available = reader
                .fill_buf()
                .map_err(|error| SimError::Invalid(format!("trace read failed: {error}")))?;
            if available.is_empty() {
                if line.is_empty() {
                    return Ok(pages);
                }
                break;
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let consumed = newline.map_or(available.len(), |position| position + 1);
            let content_len = newline.unwrap_or(available.len());
            if line.len() + content_len > MAX_TRACE_LINE_BYTES {
                return Err(SimError::Invalid("trace line exceeds byte limit".into()));
            }
            line.extend_from_slice(&available[..content_len]);
            reader.consume(consumed);
            if newline.is_some() {
                break;
            }
        }
        let line = std::str::from_utf8(&line)
            .map_err(|_| SimError::Invalid("trace lines must be UTF-8 page IDs".into()))?;
        let page = line
            .trim()
            .parse::<u64>()
            .map_err(|_| SimError::Invalid("trace lines must contain unsigned page IDs".into()))?;
        pages.push(page);
    }
}

fn next_random(state: &mut u64) -> u64 {
    // SplitMix64: compact, reproducible across platforms and independent of std RNG versions.
    *state = state.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

pub fn simulate(pages: &[u64], config: &Config) -> Result<Metrics, SimError> {
    simulate_accesses(pages, &[], config)
}

pub fn simulate_trace(trace: &Trace, config: &Config) -> Result<Metrics, SimError> {
    let pages = build_trace(trace)?;
    let writes = match trace {
        Trace::ReplayWrites { writes, .. } => writes.as_slice(),
        _ => &[],
    };
    simulate_accesses(&pages, writes, config)
}

fn simulate_accesses(pages: &[u64], writes: &[bool], config: &Config) -> Result<Metrics, SimError> {
    if pages.len() > MAX_TRACE_PAGES {
        return Err(SimError::TraceTooLarge);
    }
    if !writes.is_empty() && writes.len() != pages.len() {
        return Err(SimError::Invalid(
            "writes must have one flag per page".into(),
        ));
    }
    if config.page_size_bytes == 0 {
        return Err(SimError::Invalid("page_size_bytes must be positive".into()));
    }
    let capacity = config.cache_pages;
    let mut cache: HashMap<u64, Entry> = HashMap::with_capacity(capacity.min(MAX_TRACE_PAGES));
    let mut lru = VecDeque::new();
    let mut clock = Vec::new();
    let mut hand = 0_usize;
    let mut hits = 0;
    let mut evictions = 0;
    let mut prefetched = 0;
    let mut useful = 0;
    let mut demand_reads = 0_usize;
    let mut dirty = HashSet::new();
    let mut writeback_events = 0;

    for (index, &page) in pages.iter().enumerate() {
        demand_reads += 1;
        if let Some(entry) = cache.get_mut(&page) {
            hits += 1;
            if entry.prefetched {
                entry.prefetched = false;
                useful += 1;
            }
            entry.referenced = true;
            if config.policy == Policy::Lru {
                touch_lru(&mut lru, page);
            }
        } else {
            insert(
                page,
                false,
                capacity,
                config.policy,
                &mut cache,
                &mut lru,
                &mut clock,
                &mut hand,
                &mut evictions,
            );
            for offset in 1..=config.readahead_pages {
                let ahead = page.saturating_add(offset as u64);
                if ahead == page || cache.contains_key(&ahead) {
                    continue;
                }
                if capacity == 0 {
                    continue;
                }
                insert(
                    ahead,
                    true,
                    capacity,
                    config.policy,
                    &mut cache,
                    &mut lru,
                    &mut clock,
                    &mut hand,
                    &mut evictions,
                );
                prefetched += 1;
            }
        }
        if writes.get(index).copied().unwrap_or(false) {
            dirty.insert(page);
            if dirty.len() >= 8 {
                dirty.clear();
                writeback_events += 1;
            }
        }
    }
    let accesses = pages.len();
    let distinct = pages.iter().copied().collect::<HashSet<_>>().len();
    let fetched_pages = demand_reads.saturating_sub(hits).saturating_add(prefetched);
    let ppm = |num: usize, den: usize| {
        if den == 0 {
            0
        } else {
            ((num as u128 * 1_000_000) / den as u128) as u64
        }
    };
    let pressure = if capacity == 0 {
        if distinct == 0 {
            0
        } else {
            1_000_000
        }
    } else {
        ppm(distinct, capacity)
    };
    Ok(Metrics {
        accesses,
        hits,
        misses: accesses - hits,
        hit_ratio_ppm: ppm(hits, accesses),
        bytes_fetched: fetched_pages as u128 * config.page_size_bytes as u128,
        demand_bytes: (accesses - hits) as u128 * config.page_size_bytes as u128,
        readahead_pages_fetched: prefetched,
        readahead_pages_useful: useful,
        readahead_usefulness_ppm: ppm(useful, prefetched),
        evictions,
        eviction_rate_ppm: ppm(evictions, accesses),
        working_set_pages: distinct,
        cache_pages: capacity,
        working_set_pressure_ppm: pressure,
        prefetched_use_ratio_ppm: ppm(useful, prefetched),
        read_amplification_ppm: ppm(fetched_pages, demand_reads.saturating_sub(hits)),
        writeback_events,
    })
}

fn touch_lru(lru: &mut VecDeque<u64>, page: u64) {
    if let Some(pos) = lru.iter().position(|&p| p == page) {
        lru.remove(pos);
    }
    lru.push_back(page);
}

#[allow(clippy::too_many_arguments)]
fn insert(
    page: u64,
    prefetched: bool,
    capacity: usize,
    policy: Policy,
    cache: &mut HashMap<u64, Entry>,
    lru: &mut VecDeque<u64>,
    clock: &mut Vec<u64>,
    hand: &mut usize,
    evictions: &mut usize,
) {
    if capacity == 0 {
        return;
    }
    if cache.len() == capacity {
        let victim = match policy {
            Policy::Lru => lru.pop_front().expect("LRU contains cached pages"),
            Policy::Clock => loop {
                if *hand >= clock.len() {
                    *hand = 0;
                }
                let candidate = clock[*hand];
                let entry = cache
                    .get_mut(&candidate)
                    .expect("clock contains cached pages");
                if entry.referenced {
                    entry.referenced = false;
                    *hand = (*hand + 1) % clock.len();
                } else {
                    *hand = (*hand + 1) % clock.len();
                    break candidate;
                }
            },
        };
        cache.remove(&victim);
        if policy == Policy::Clock {
            if let Some(pos) = clock.iter().position(|&p| p == victim) {
                clock.remove(pos);
                if pos < *hand {
                    *hand -= 1;
                }
                if *hand >= clock.len() {
                    *hand = 0;
                }
            }
        }
        *evictions += 1;
    }
    cache.insert(
        page,
        Entry {
            referenced: true,
            prefetched,
        },
    );
    match policy {
        Policy::Lru => lru.push_back(page),
        Policy::Clock => clock.push(page),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(policy: Policy, cache_pages: usize, readahead_pages: usize) -> Config {
        Config {
            cache_pages,
            page_size_bytes: 4096,
            readahead_pages,
            policy,
        }
    }

    #[test]
    fn lru_and_readahead_account_for_hits_usefulness_and_evictions() {
        let pages = [0, 1, 2, 0, 1];
        let m = simulate(&pages, &config(Policy::Lru, 3, 2)).unwrap();
        assert_eq!(
            (
                m.hits,
                m.misses,
                m.readahead_pages_fetched,
                m.readahead_pages_useful
            ),
            (4, 1, 2, 2)
        );
        assert_eq!(m.bytes_fetched, 3 * 4096);
        let thrash = simulate(&[0, 1, 2, 3, 0, 1, 2, 3], &config(Policy::Lru, 2, 0)).unwrap();
        assert_eq!(thrash.evictions, 6);
        assert_eq!(thrash.working_set_pressure_ppm, 2_000_000);
    }

    #[test]
    fn clock_handles_zero_and_one_page_caches_deterministically() {
        let pages = [1, 2, 1, 2];
        let zero = simulate(&pages, &config(Policy::Clock, 0, 3)).unwrap();
        assert_eq!(
            (zero.hits, zero.bytes_fetched, zero.evictions),
            (0, 4 * 4096, 0)
        );
        let a = simulate(&pages, &config(Policy::Clock, 1, 0)).unwrap();
        let b = simulate(&pages, &config(Policy::Clock, 1, 0)).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.hits, 0);
    }

    #[test]
    fn synthetic_generation_is_seeded_and_bounded() {
        let trace = Trace::Synthetic {
            kind: WorkloadKind::Mixed,
            working_set: 17,
            accesses: 500,
            seed: 7,
            sequential_fraction: 0.6,
        };
        assert_eq!(build_trace(&trace).unwrap(), build_trace(&trace).unwrap());
        let bad = Trace::Synthetic {
            kind: WorkloadKind::Random,
            working_set: MAX_WORKING_SET + 1,
            accesses: 1,
            seed: 1,
            sequential_fraction: 0.0,
        };
        assert!(build_trace(&bad).is_err());
    }

    #[test]
    fn line_ingestion_is_bounded_and_writeback_metrics_are_reported() {
        let trace = read_trace_lines(std::io::Cursor::new("3\n8\n3\n")).unwrap();
        assert_eq!(trace, [3, 8, 3]);
        assert!(read_trace_lines(std::io::Cursor::new("3\nnope\n")).is_err());
        let too_many = "0\n".repeat(MAX_TRACE_PAGES + 1);
        assert!(matches!(
            read_trace_lines(std::io::Cursor::new(too_many)),
            Err(SimError::TraceTooLarge)
        ));
        let trace = Trace::ReplayWrites {
            pages: (0..8).collect(),
            writes: vec![true; 8],
        };
        let metrics = simulate_trace(&trace, &config(Policy::Lru, 16, 0)).unwrap();
        assert_eq!(metrics.writeback_events, 1);
        assert_eq!(metrics.read_amplification_ppm, 1_000_000);
        assert_eq!(metrics.prefetched_use_ratio_ppm, 0);
    }
}
