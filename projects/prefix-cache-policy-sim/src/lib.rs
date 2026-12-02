use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

pub const VERSION: u32 = 1;
const MAX_RECORDS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub prefix: String,
    pub tokens: u64,
    pub arrival_ms: u64,
    pub weight: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    Frequency,
    SizeAware,
}
impl Policy {
    pub fn all() -> [Policy; 3] {
        [Policy::Lru, Policy::Frequency, Policy::SizeAware]
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Report {
    pub version: u32,
    pub policy: Policy,
    pub requests: u64,
    pub hits: u64,
    pub hit_rate_ppm: u64,
    pub reused_tokens: u64,
    pub evictions: u64,
    pub occupancy_tokens: u64,
    pub peak_occupancy_tokens: u64,
    pub service_cost: u64,
    pub capacity_tokens: u64,
}
#[derive(Clone, Debug)]
struct Entry {
    tokens: u64,
    frequency: u64,
    last: u64,
}

pub fn read_trace<R: BufRead>(r: R) -> Result<Vec<Request>, String> {
    let mut rows = Vec::new();
    let mut prev = 0;
    for (i, line) in r.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        if rows.len() >= MAX_RECORDS {
            return Err("trace exceeds record limit".into());
        }
        let x: Request = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", i + 1))?;
        if x.version != VERSION {
            return Err(format!("unsupported version on line {}", i + 1));
        }
        if x.prefix.is_empty() || x.prefix.len() > 256 || x.tokens == 0 || x.weight == 0 {
            return Err(format!("invalid request on line {}", i + 1));
        }
        if !rows.is_empty() && x.arrival_ms < prev {
            return Err(format!("arrival times decrease on line {}", i + 1));
        }
        prev = x.arrival_ms;
        rows.push(x);
    }
    Ok(rows)
}
pub fn write_trace<W: Write>(w: &mut W, rows: &[Request]) -> Result<(), String> {
    for x in rows {
        serde_json::to_writer(&mut *w, x).map_err(|e| e.to_string())?;
        w.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn simulate(rows: &[Request], capacity: u64, policy: Policy) -> Result<Report, String> {
    if capacity == 0 {
        return Err("capacity must be positive".into());
    }
    if rows.len() > MAX_RECORDS {
        return Err("trace exceeds record limit".into());
    }
    let mut cache: BTreeMap<String, Entry> = BTreeMap::new();
    let (mut hits, mut reused, mut evictions, mut cost, mut peak) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for (seq, r) in rows.iter().enumerate() {
        if r.version != VERSION || r.prefix.is_empty() || r.tokens == 0 || r.weight == 0 {
            return Err(format!("invalid request at index {seq}"));
        }
        cost = cost.saturating_add(r.tokens.saturating_mul(r.weight));
        if let Some(e) = cache.get_mut(&r.prefix) {
            hits += 1;
            reused = reused.saturating_add(e.tokens.min(r.tokens));
            cost = cost.saturating_sub(e.tokens.min(r.tokens).saturating_mul(r.weight));
            e.frequency = e.frequency.saturating_add(1);
            e.last = seq as u64;
            continue;
        }
        if r.tokens > capacity {
            continue;
        }
        // Admission: LRU admits all; frequency requires a repeat; size-aware admits entries no larger than half the cache.
        let admit = match policy {
            Policy::Lru => true,
            Policy::Frequency => rows[seq + 1..].iter().any(|n| n.prefix == r.prefix),
            Policy::SizeAware => r.tokens <= capacity / 2,
        };
        if !admit {
            continue;
        }
        while cache
            .values()
            .map(|e| e.tokens)
            .sum::<u64>()
            .saturating_add(r.tokens)
            > capacity
        {
            let victim = cache
                .iter()
                .min_by(|(ka, a), (kb, b)| match policy {
                    Policy::Lru => a.last.cmp(&b.last).then(ka.cmp(kb)),
                    Policy::Frequency => a
                        .frequency
                        .cmp(&b.frequency)
                        .then(a.last.cmp(&b.last))
                        .then(ka.cmp(kb)),
                    Policy::SizeAware => {
                        let sa = (a.frequency as u128).saturating_mul(a.tokens as u128);
                        let sb = (b.frequency as u128).saturating_mul(b.tokens as u128);
                        sa.cmp(&sb).then(a.last.cmp(&b.last)).then(ka.cmp(kb))
                    }
                })
                .map(|(k, _)| k.clone())
                .ok_or("cache accounting invariant failed")?;
            cache.remove(&victim);
            evictions += 1;
        }
        cache.insert(
            r.prefix.clone(),
            Entry {
                tokens: r.tokens,
                frequency: 1,
                last: seq as u64,
            },
        );
        let occ = cache.values().map(|e| e.tokens).sum();
        peak = peak.max(occ);
    }
    let occ = cache.values().map(|e| e.tokens).sum();
    if occ > capacity {
        return Err("capacity invariant violated".into());
    }
    let n = rows.len() as u64;
    Ok(Report {
        version: VERSION,
        policy,
        requests: n,
        hits,
        hit_rate_ppm: hits.saturating_mul(1_000_000).checked_div(n).unwrap_or(0),
        reused_tokens: reused,
        evictions,
        occupancy_tokens: occ,
        peak_occupancy_tokens: peak,
        service_cost: cost,
        capacity_tokens: capacity,
    })
}

#[derive(Clone, Debug)]
pub struct Generator {
    pub seed: u64,
    pub requests: usize,
    pub prefixes: usize,
    pub max_tokens: u64,
}
pub fn generate(g: &Generator) -> Result<Vec<Request>, String> {
    if g.requests == 0 || g.requests > MAX_RECORDS || g.prefixes == 0 || g.max_tokens == 0 {
        return Err("generator bounds must be positive and request count bounded".into());
    }
    let mut s = g.seed;
    let mut out = Vec::with_capacity(g.requests);
    for i in 0..g.requests {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let hot = if s % 10 < 7 {
            (s >> 8) % g.prefixes.min(4) as u64
        } else {
            (s >> 8) % g.prefixes as u64
        };
        out.push(Request {
            version: VERSION,
            prefix: format!("prefix-{hot}"),
            tokens: 1 + (s >> 16) % g.max_tokens,
            arrival_ms: i as u64,
            weight: 1 + (s >> 32) % 4,
        });
    }
    Ok(out)
}
