use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct MessageId(pub String);

#[derive(Clone, Debug)]
pub struct Fragment {
    pub id: MessageId,
    pub offset: u64,
    pub total_len: u64,
    pub data: Vec<u8>,
    /// Monotonic caller-supplied time in milliseconds.
    pub now_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlapPolicy {
    RejectAny,
    RejectConflicting,
    FirstSeen,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_message_bytes: u64,
    pub max_incomplete_messages: usize,
    pub max_retained_bytes: usize,
    pub ttl_ms: u64,
    pub overlap_policy: OverlapPolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_message_bytes: 16 * 1024 * 1024,
            max_incomplete_messages: 4096,
            max_retained_bytes: 64 * 1024 * 1024,
            ttl_ms: 30_000,
            overlap_policy: OverlapPolicy::RejectConflicting,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Diagnostic {
    Rejected {
        id: MessageId,
        reason: String,
    },
    Expired {
        id: MessageId,
        retained_bytes: usize,
    },
    Evicted {
        id: MessageId,
        retained_bytes: usize,
        reason: String,
    },
    Completed {
        id: MessageId,
        bytes: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pending,
    Complete(Vec<u8>),
    Rejected(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub incomplete_messages: usize,
    pub retained_bytes: usize,
    pub completed_messages: u64,
    pub rejected_fragments: u64,
    pub expirations: u64,
    pub evictions: u64,
    pub resource_limit_events: u64,
}

#[derive(Debug)]
struct Assembly {
    total: u64,
    pieces: BTreeMap<u64, Vec<u8>>,
    retained: usize,
    updated_ms: u64,
}

pub struct Reassembler {
    config: Config,
    assemblies: HashMap<MessageId, Assembly>,
    stats: Stats,
    diagnostics: Vec<Diagnostic>,
}

impl Reassembler {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            assemblies: HashMap::new(),
            stats: Stats::default(),
            diagnostics: Vec::new(),
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    pub fn expire(&mut self, now_ms: u64) {
        let ttl = self.config.ttl_ms;
        let expired: Vec<_> = self
            .assemblies
            .iter()
            .filter(|(_, a)| now_ms.saturating_sub(a.updated_ms) >= ttl)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(a) = self.assemblies.remove(&id) {
                self.stats.retained_bytes -= a.retained;
                self.stats.incomplete_messages -= 1;
                self.stats.expirations += 1;
                self.diagnostics.push(Diagnostic::Expired {
                    id,
                    retained_bytes: a.retained,
                });
            }
        }
    }

    pub fn push(&mut self, fragment: Fragment) -> Outcome {
        self.expire(fragment.now_ms);
        // Never let invalid or conflicting input evict a valid assembly merely by
        // introducing a new identity. Admission and capacity checks follow validation.
        let end = match fragment.offset.checked_add(fragment.data.len() as u64) {
            Some(end) => end,
            None => return self.reject(fragment.id, "fragment range overflows"),
        };
        if fragment.total_len > self.config.max_message_bytes {
            self.stats.resource_limit_events += 1;
            return self.reject(fragment.id, "declared message exceeds size limit");
        }
        if fragment.total_len == 0 || end > fragment.total_len || fragment.data.is_empty() {
            return self.reject(fragment.id, "invalid fragment range");
        }
        if let Some(a) = self.assemblies.get(&fragment.id) {
            if a.total != fragment.total_len {
                return self.reject(fragment.id, "declared total length changed");
            }
        } else {
            if self.config.max_incomplete_messages == 0 {
                self.stats.resource_limit_events += 1;
                return self.reject(fragment.id, "incomplete message limit is zero");
            }
        }

        let empty = Assembly {
            total: fragment.total_len,
            pieces: BTreeMap::new(),
            retained: 0,
            updated_ms: fragment.now_ms,
        };
        let assembly = self.assemblies.get(&fragment.id).unwrap_or(&empty);
        let overlaps = overlaps(assembly, fragment.offset, &fragment.data);
        let has_conflict = overlaps.iter().any(|(start, end, bytes)| {
            let existing = byte_range(assembly, *start, *end);
            existing.as_slice() != bytes.as_slice()
        });
        let reject = match self.config.overlap_policy {
            OverlapPolicy::RejectAny => !overlaps.is_empty(),
            OverlapPolicy::RejectConflicting => has_conflict,
            OverlapPolicy::FirstSeen => false,
        };
        if reject {
            return self.reject(
                fragment.id,
                if has_conflict {
                    "conflicting overlap"
                } else {
                    "duplicate or overlapping range"
                },
            );
        }

        let new_bytes = fragment
            .data
            .iter()
            .enumerate()
            .filter(|(i, _)| !contains_byte(assembly, fragment.offset + *i as u64))
            .count();
        if new_bytes
            > self
                .config
                .max_retained_bytes
                .saturating_sub(self.stats.retained_bytes)
        {
            self.stats.resource_limit_events += 1;
            return self.reject(fragment.id, "retained byte limit exceeded");
        }
        if !self.assemblies.contains_key(&fragment.id) {
            while self.assemblies.len() >= self.config.max_incomplete_messages {
                self.evict_oldest("message concurrency limit");
            }
            self.assemblies.insert(fragment.id.clone(), empty);
            self.stats.incomplete_messages += 1;
        }
        let a = self
            .assemblies
            .get_mut(&fragment.id)
            .expect("assembly exists");
        a.updated_ms = fragment.now_ms;
        insert_first_seen(a, fragment.offset, &fragment.data);
        a.retained += new_bytes;
        self.stats.retained_bytes += new_bytes;
        if is_complete(a) {
            let a = self
                .assemblies
                .remove(&fragment.id)
                .expect("complete assembly exists");
            self.stats.retained_bytes -= a.retained;
            self.stats.incomplete_messages -= 1;
            self.stats.completed_messages += 1;
            let bytes = materialize(&a);
            self.diagnostics.push(Diagnostic::Completed {
                id: fragment.id,
                bytes: bytes.len(),
            });
            Outcome::Complete(bytes)
        } else {
            Outcome::Pending
        }
    }

    fn reject(&mut self, id: MessageId, reason: &str) -> Outcome {
        self.stats.rejected_fragments += 1;
        self.diagnostics.push(Diagnostic::Rejected {
            id,
            reason: reason.to_owned(),
        });
        Outcome::Rejected(reason.to_owned())
    }

    fn evict_oldest(&mut self, reason: &str) {
        let id = self
            .assemblies
            .iter()
            .min_by_key(|(_, a)| (a.updated_ms, a.retained))
            .map(|(id, _)| id.clone());
        if let Some(id) = id {
            if let Some(a) = self.assemblies.remove(&id) {
                self.stats.retained_bytes -= a.retained;
                self.stats.incomplete_messages -= 1;
                self.stats.evictions += 1;
                self.stats.resource_limit_events += 1;
                self.diagnostics.push(Diagnostic::Evicted {
                    id,
                    retained_bytes: a.retained,
                    reason: reason.to_owned(),
                });
            }
        }
    }
}

fn contains_byte(a: &Assembly, pos: u64) -> bool {
    a.pieces
        .range(..=pos)
        .next_back()
        .is_some_and(|(start, data)| pos < *start + data.len() as u64)
}

fn overlaps(a: &Assembly, offset: u64, data: &[u8]) -> Vec<(u64, u64, Vec<u8>)> {
    let end = offset + data.len() as u64;
    let mut out = Vec::new();
    for (start, existing) in &a.pieces {
        let existing_end = *start + existing.len() as u64;
        let lo = offset.max(*start);
        let hi = end.min(existing_end);
        if lo < hi {
            out.push((
                lo,
                hi,
                data[(lo - offset) as usize..(hi - offset) as usize].to_vec(),
            ));
        }
    }
    out
}

fn byte_range(a: &Assembly, start: u64, end: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity((end - start) as usize);
    for pos in start..end {
        let (_, data) = a
            .pieces
            .range(..=pos)
            .next_back()
            .expect("overlapping byte exists");
        out.push(data[(pos - a.pieces.range(..=pos).next_back().unwrap().0) as usize]);
    }
    out
}

fn insert_first_seen(a: &mut Assembly, offset: u64, data: &[u8]) {
    let mut run_start = None;
    let mut run = Vec::new();
    for (i, byte) in data.iter().enumerate() {
        let pos = offset + i as u64;
        if contains_byte(a, pos) {
            if let Some(start) = run_start.take() {
                a.pieces.insert(start, std::mem::take(&mut run));
            }
        } else {
            run_start.get_or_insert(pos);
            run.push(*byte);
        }
    }
    if let Some(start) = run_start {
        a.pieces.insert(start, run);
    }
}

fn is_complete(a: &Assembly) -> bool {
    a.retained as u64 == a.total
}

fn materialize(a: &Assembly) -> Vec<u8> {
    let mut out = vec![0; a.total as usize];
    for (start, data) in &a.pieces {
        out[*start as usize..*start as usize + data.len()].copy_from_slice(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frag(id: &str, offset: u64, total: u64, data: &[u8], now: u64) -> Fragment {
        Fragment {
            id: MessageId(id.into()),
            offset,
            total_len: total,
            data: data.into(),
            now_ms: now,
        }
    }
    #[test]
    fn out_of_order_duplicate_conflict_and_bounded_eviction() {
        let mut r = Reassembler::new(Config {
            max_message_bytes: 8,
            max_incomplete_messages: 1,
            max_retained_bytes: 4,
            ttl_ms: 10,
            overlap_policy: OverlapPolicy::RejectConflicting,
        });
        assert_eq!(r.push(frag("a", 2, 4, b"cd", 0)), Outcome::Pending);
        assert_eq!(r.push(frag("a", 2, 4, b"cd", 1)), Outcome::Pending);
        assert!(matches!(
            r.push(frag("a", 2, 4, b"XY", 2)),
            Outcome::Rejected(_)
        ));
        assert_eq!(
            r.push(frag("a", 0, 4, b"ab", 3)),
            Outcome::Complete(b"abcd".to_vec())
        );
        assert_eq!(r.stats().retained_bytes, 0);
        assert_eq!(r.push(frag("b", 0, 4, b"ab", 4)), Outcome::Pending);
        assert_eq!(r.push(frag("c", 0, 4, b"cd", 5)), Outcome::Pending);
        assert_eq!(r.stats().retained_bytes, 2);
        assert_eq!(r.stats().evictions, 1);
        r.expire(15);
        assert_eq!(r.stats().retained_bytes, 0);
        assert_eq!(r.stats().expirations, 1);
    }

    #[test]
    fn oversized_or_unretainable_input_does_not_evict_existing_state() {
        let mut r = Reassembler::new(Config {
            max_message_bytes: 8,
            max_incomplete_messages: 1,
            max_retained_bytes: 2,
            ttl_ms: 100,
            overlap_policy: OverlapPolicy::RejectConflicting,
        });
        assert_eq!(r.push(frag("kept", 0, 4, b"a", 0)), Outcome::Pending);
        assert!(matches!(
            r.push(frag("large", 0, 9, b"x", 1)),
            Outcome::Rejected(_)
        ));
        assert!(matches!(
            r.push(frag("full", 0, 4, b"yz", 2)),
            Outcome::Rejected(_)
        ));
        assert_eq!(r.stats().incomplete_messages, 1);
        assert_eq!(r.stats().retained_bytes, 1);
        assert_eq!(r.push(frag("kept", 1, 4, b"b", 3)), Outcome::Pending);
    }
}
