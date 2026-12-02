use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Alloc {
        id: u64,
        size: u64,
        #[serde(default = "one")]
        alignment: u64,
        lifetime: u64,
    },
    Free {
        id: u64,
    },
}
fn one() -> u64 {
    1
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub capacity: u64,
    pub events: Vec<Event>,
}
impl Trace {
    pub fn parse(s: &str) -> Result<Self, String> {
        if s.len() > MAX_BYTES {
            return Err("trace exceeds byte limit".into());
        }
        let t: Self = serde_json::from_str(s).map_err(|e| format!("invalid trace: {e}"))?;
        t.validate()?;
        Ok(t)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.capacity == 0 || self.events.len() > MAX_EVENTS {
            return Err("capacity must be positive and events bounded".into());
        }
        let mut live = HashMap::new();
        for (i, e) in self.events.iter().enumerate() {
            match *e {
                Event::Alloc {
                    id,
                    size,
                    alignment,
                    lifetime,
                } => {
                    if size == 0 || alignment == 0 || !alignment.is_power_of_two() || lifetime == 0
                    {
                        return Err(format!("invalid allocation {id}"));
                    }
                    if live.insert(id, (i, lifetime)).is_some() {
                        return Err(format!("duplicate live id {id}"));
                    }
                }
                Event::Free { id } => {
                    if let Some((allocated_at, lifetime)) = live.remove(&id) {
                        if i - allocated_at > lifetime as usize {
                            return Err(format!("allocation {id} exceeds declared lifetime"));
                        }
                    } else {
                        return Err(format!("free of non-live id {id}"));
                    }
                }
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    FirstFit,
    BestFit,
    SizeClass,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub policy: Policy,
    pub peak_reserved_bytes: u64,
    pub peak_live_bytes: u64,
    pub external_fragmentation_bytes: u64,
    pub reuse_count: u64,
    pub allocation_failures: u64,
    pub final_reserved_bytes: u64,
}
#[derive(Clone)]
struct Block {
    start: u64,
    size: u64,
    free: bool,
}
fn align(v: u64, a: u64) -> Option<u64> {
    v.checked_add(a - 1).map(|x| x & !(a - 1))
}
pub fn replay(t: &Trace, p: Policy, coalesce: bool) -> Result<Report, String> {
    t.validate()?;
    let mut blocks: Vec<Block> = vec![];
    let mut allocs: HashMap<u64, (u64, u64)> = HashMap::new();
    let mut reserved = 0u64;
    let (mut peak_r, mut peak_l, mut live, mut frag, mut reuse, mut failures) = (0, 0, 0, 0, 0, 0);
    for e in &t.events {
        match *e {
            Event::Alloc {
                id,
                size,
                alignment,
                ..
            } => {
                let mut candidates: Vec<(usize, u64, u64)> = vec![];
                for (i, b) in blocks.iter().enumerate().filter(|(_, b)| b.free) {
                    let Some(pos) = align(b.start, alignment) else {
                        continue;
                    };
                    let end = match pos.checked_add(size) {
                        Some(x) => x,
                        None => continue,
                    };
                    if end <= b.start + b.size {
                        candidates.push((i, pos, b.size));
                    }
                }
                let choice = match p {
                    Policy::FirstFit => candidates.first().copied(),
                    Policy::BestFit => candidates.iter().min_by_key(|x| x.2).copied(),
                    Policy::SizeClass => candidates
                        .iter()
                        .filter(|x| x.2.is_power_of_two() && x.2 >= size)
                        .min_by_key(|x| x.2)
                        .copied()
                        .or_else(|| candidates.first().copied()),
                };
                let allocated_start;
                if let Some((idx, pos, _)) = choice {
                    allocated_start = pos;
                    let old = blocks.remove(idx);
                    let end = pos + size;
                    if old.start < pos {
                        blocks.push(Block {
                            start: old.start,
                            size: pos - old.start,
                            free: true,
                        });
                    }
                    blocks.push(Block {
                        start: pos,
                        size,
                        free: false,
                    });
                    if end < old.start + old.size {
                        blocks.push(Block {
                            start: end,
                            size: old.start + old.size - end,
                            free: true,
                        });
                    }
                    blocks.sort_by_key(|b| b.start);
                    reuse += 1;
                } else {
                    let pos = align(reserved, alignment).ok_or("address overflow")?;
                    allocated_start = pos;
                    let end = pos.checked_add(size).ok_or("address overflow")?;
                    if end > t.capacity {
                        failures += 1;
                        continue;
                    }
                    if pos > reserved {
                        blocks.push(Block {
                            start: reserved,
                            size: pos - reserved,
                            free: true,
                        });
                    }
                    blocks.push(Block {
                        start: pos,
                        size,
                        free: false,
                    });
                    reserved = end;
                    blocks.sort_by_key(|b| b.start);
                }
                allocs.insert(id, (allocated_start, size));
                live += size;
                peak_l = peak_l.max(live);
                peak_r = peak_r.max(reserved);
            }
            Event::Free { id } => {
                if let Some((start, size)) = allocs.remove(&id) {
                    live -= size;
                    if let Some(b) = blocks.iter_mut().find(|b| !b.free && b.start == start) {
                        b.free = true;
                    }
                    if coalesce {
                        blocks.sort_by_key(|b| b.start);
                        let mut merged: Vec<Block> = vec![];
                        for b in blocks.drain(..) {
                            if let Some(last) = merged.last_mut() {
                                if last.free && b.free && last.start + last.size == b.start {
                                    last.size += b.size;
                                    continue;
                                }
                            }
                            merged.push(b);
                        }
                        blocks = merged;
                    }
                    let largest = blocks
                        .iter()
                        .filter(|b| b.free)
                        .map(|b| b.size)
                        .max()
                        .unwrap_or(0);
                    let free = reserved.saturating_sub(live);
                    frag = frag.max(free.saturating_sub(largest));
                }
            }
        }
    }
    Ok(Report {
        policy: p,
        peak_reserved_bytes: peak_r,
        peak_live_bytes: peak_l,
        external_fragmentation_bytes: frag,
        reuse_count: reuse,
        allocation_failures: failures,
        final_reserved_bytes: reserved,
    })
}
pub fn synthetic(
    seed: u64,
    n: usize,
    max_size: u64,
    lifetime: usize,
    capacity: u64,
) -> Result<Trace, String> {
    if n == 0 || max_size == 0 || lifetime == 0 {
        return Err("generator arguments must be positive".into());
    }
    if n.saturating_mul(2) > MAX_EVENTS {
        return Err("generated event limit exceeded".into());
    }
    let (mut x, mut events) = (seed, vec![]);
    for i in 0..n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        events.push(Event::Alloc {
            id: i as u64,
            size: 1 + x % max_size,
            alignment: 1u64 << (x % 7),
            lifetime: (n.saturating_mul(2)) as u64,
        });
        if i >= lifetime {
            events.push(Event::Free {
                id: (i - lifetime) as u64,
            });
        }
    }
    for i in n.saturating_sub(lifetime)..n {
        events.push(Event::Free { id: i as u64 });
    }
    let t = Trace { capacity, events };
    t.validate()?;
    Ok(t)
}
