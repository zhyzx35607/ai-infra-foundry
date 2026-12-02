use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub sequence: u64,
    pub timestamp: i64,
    pub offset: u64,
    pub length: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub id: u64,
    pub start_sequence: u64,
    pub end_sequence: u64,
    pub byte_length: u64,
    pub records: Vec<Record>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub segments: Vec<Segment>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub sequence: u64,
    pub timestamp: i64,
    pub offset: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentIndex {
    pub segment_id: u64,
    pub entries: Vec<IndexEntry>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparseIndex {
    pub segments: Vec<SegmentIndex>,
}
#[derive(Clone, Copy, Debug)]
pub enum Sampling {
    FixedStride(usize),
    ByteBudget(u64),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    pub segment_id: u64,
    pub byte_start: u64,
    pub byte_end: u64,
    pub scan_records: usize,
    pub io_bytes: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum IndexError {
    EmptySegment(u64),
    SequenceMismatch(u64),
    SequenceGap(u64, u64),
    SequenceOverlap(u64, u64),
    InvalidRecord(u64),
    TimestampOrder(u64),
}
impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for IndexError {}

impl Manifest {
    pub fn validate(&self) -> Result<(), IndexError> {
        let mut previous = None;
        for s in &self.segments {
            if s.records.is_empty() {
                return Err(IndexError::EmptySegment(s.id));
            }
            if s.start_sequence != s.records[0].sequence
                || s.end_sequence != s.records[s.records.len() - 1].sequence
            {
                return Err(IndexError::SequenceMismatch(s.id));
            }
            let mut seq = None;
            let mut end = 0;
            let mut timestamp = None;
            for r in &s.records {
                if r.offset < end
                    || r.offset.saturating_add(u64::from(r.length)) > s.byte_length
                    || seq.is_some_and(|p| r.sequence <= p)
                {
                    return Err(IndexError::InvalidRecord(s.id));
                }
                if timestamp.is_some_and(|p| r.timestamp < p) {
                    return Err(IndexError::TimestampOrder(s.id));
                }
                seq = Some(r.sequence);
                timestamp = Some(r.timestamp);
                end = r.offset + u64::from(r.length);
            }
            if let Some((id, last)) = previous {
                if s.id <= id {
                    return Err(IndexError::SequenceMismatch(s.id));
                }
                if s.start_sequence <= last {
                    return Err(IndexError::SequenceOverlap(last, s.start_sequence));
                }
                if last.checked_add(1) != Some(s.start_sequence) {
                    return Err(IndexError::SequenceGap(last, s.start_sequence));
                }
            }
            previous = Some((s.id, s.end_sequence));
        }
        Ok(())
    }
}

impl SparseIndex {
    pub fn build(m: &Manifest, policy: Sampling) -> Result<Self, IndexError> {
        m.validate()?;
        let segments = m
            .segments
            .iter()
            .map(|s| {
                let stride = match policy {
                    Sampling::FixedStride(n) => n.max(1),
                    Sampling::ByteBudget(b) => {
                    let desired = s.byte_length.div_ceil(b.max(1)).max(1);
                    usize::try_from(desired).unwrap_or(usize::MAX)
                    }
                };
                let mut entries: Vec<_> = s
                    .records
                    .iter()
                    .step_by(stride)
                    .map(|r| IndexEntry {
                        sequence: r.sequence,
                        timestamp: r.timestamp,
                        offset: r.offset,
                    })
                    .collect();
                let last = s.records.last().unwrap();
                if entries.last().is_none_or(|e| e.sequence != last.sequence) {
                    entries.push(IndexEntry {
                        sequence: last.sequence,
                        timestamp: last.timestamp,
                        offset: last.offset,
                    });
                }
                SegmentIndex {
                    segment_id: s.id,
                    entries,
                }
            })
            .collect();
        Ok(Self { segments })
    }
    pub fn memory_bytes(&self) -> usize {
        self.segments
            .iter()
            .map(|s| s.entries.len() * std::mem::size_of::<IndexEntry>())
            .sum()
    }
    pub fn lookup_sequence(&self, m: &Manifest, sequence: u64) -> Option<Lookup> {
        if m.validate().is_err() { return None; }
        let s = m
            .segments
            .iter()
            .find(|s| sequence >= s.start_sequence && sequence <= s.end_sequence)?;
        let idx = self.segments.iter().find(|i| i.segment_id == s.id)?;
        let e = idx
            .entries
            .partition_point(|e| e.sequence <= sequence)
            .checked_sub(1)
            .map(|n| &idx.entries[n])?;
        let pos = s
            .records
            .binary_search_by_key(&sequence, |r| r.sequence)
            .ok()?;
        let end = idx
            .entries
            .iter()
            .find(|e| e.sequence > sequence)
            .map_or(s.byte_length, |e| e.offset);
        Some(Lookup {
            segment_id: s.id,
            byte_start: e.offset,
            byte_end: end,
            scan_records: pos
                .saturating_sub(s.records.partition_point(|r| r.sequence < e.sequence)),
            io_bytes: end.saturating_sub(e.offset),
        })
    }
    pub fn lookup_timestamp(&self, m: &Manifest, timestamp: i64) -> Option<Lookup> {
        if m.validate().is_err() { return None; }
        let s = m.segments.iter().find(|s| {
            timestamp >= s.records[0].timestamp
                && timestamp <= s.records[s.records.len() - 1].timestamp
        })?;
        let ix = self.segments.iter().find(|i| i.segment_id == s.id)?;
        let e = ix
            .entries
            .partition_point(|e| e.timestamp <= timestamp)
            .checked_sub(1)
            .map(|n| &ix.entries[n])?;
        let pos = s.records.partition_point(|r| r.timestamp < timestamp);
        if pos >= s.records.len() {
            return None;
        }
        let end = ix
            .entries
            .iter()
            .find(|e| e.timestamp > s.records[pos].timestamp)
            .map_or(s.byte_length, |e| e.offset);
        Some(Lookup {
            segment_id: s.id,
            byte_start: e.offset,
            byte_end: end,
            scan_records: pos
                .saturating_sub(s.records.partition_point(|r| r.sequence < e.sequence)),
            io_bytes: end.saturating_sub(e.offset),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Manifest {
        let records = (0..12)
            .map(|i| Record {
                sequence: i,
                timestamp: i as i64 * 10,
                offset: i * 100,
                length: 80,
            })
            .collect();
        Manifest {
            segments: vec![Segment {
                id: 1,
                start_sequence: 0,
                end_sequence: 11,
                byte_length: 1200,
                records,
            }],
        }
    }
    #[test]
    fn sampled_lookups_are_bounded_and_validated() {
        let m = sample();
        let ix = SparseIndex::build(&m, Sampling::FixedStride(4)).unwrap();
        let q = ix.lookup_sequence(&m, 6).unwrap();
        assert_eq!(q.segment_id, 1);
        assert!(q.scan_records <= 3);
        assert!(q.byte_end > q.byte_start);
        assert_eq!(ix.lookup_timestamp(&m, 70).unwrap().scan_records, 3);
        let mut bad = m;
        bad.segments[0].records[3].sequence = 2;
        assert!(bad.validate().is_err());
    }
}
