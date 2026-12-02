use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::str;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteSpan {
    pub start: u64,
    pub end: u64,
}
impl ByteSpan {
    pub fn new(start: u64, end: u64) -> Result<Self, String> {
        if start > end {
            return Err("span start exceeds end".into());
        }
        Ok(Self { start, end })
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "span", rename_all = "snake_case")]
pub enum TokenOffset {
    Valid(ByteSpan),
    Invalid,
    Unavailable,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub id: u64,
    pub text: String,
    pub offset: TokenOffset,
}

/// Incremental byte-coordinate assembler. Incomplete trailing code points are held until more data arrives.
#[derive(Debug, Default)]
pub struct Utf8Assembler {
    pending: Vec<u8>,
    pending_start: u64,
    received: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utf8Chunk {
    pub text: String,
    pub source: ByteSpan,
}
impl Utf8Assembler {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Utf8Chunk>, String> {
        if self.pending.is_empty() {
            self.pending_start = self.received;
        }
        self.pending.extend_from_slice(bytes);
        self.received = self
            .received
            .checked_add(bytes.len() as u64)
            .ok_or("input byte offset overflow")?;
        match str::from_utf8(&self.pending) {
            Ok(s) => {
                let chunk = Utf8Chunk {
                    text: s.to_owned(),
                    source: ByteSpan {
                        start: self.pending_start,
                        end: self.received,
                    },
                };
                self.pending.clear();
                Ok(vec![chunk])
            }
            Err(e) if e.error_len().is_none() => {
                let valid = e.valid_up_to();
                if valid == 0 {
                    return Ok(Vec::new());
                }
                let s = str::from_utf8(&self.pending[..valid])
                    .map_err(|e| e.to_string())?
                    .to_owned();
                let start = self.pending_start;
                let end = start + valid as u64;
                self.pending.drain(..valid);
                self.pending_start = end;
                Ok(vec![Utf8Chunk {
                    text: s,
                    source: ByteSpan { start, end },
                }])
            }
            Err(e) => Err(format!(
                "invalid UTF-8 at byte {}",
                self.pending_start + e.valid_up_to() as u64
            )),
        }
    }
    pub fn finish(&self) -> Result<(), String> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "incomplete UTF-8 sequence at byte {}",
                self.pending_start
            ))
        }
    }
    pub fn bytes_received(&self) -> u64 {
        self.received
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    pub normalized: ByteSpan,
    pub source: ByteSpan,
}
/// Maps normalized byte regions to source bytes. Overlapping mappings are unioned deterministically.
#[derive(Debug, Clone)]
pub struct AlignmentMap {
    mappings: Vec<Mapping>,
}
impl AlignmentMap {
    pub fn new(mut mappings: Vec<Mapping>) -> Result<Self, String> {
        for m in &mappings {
            ByteSpan::new(m.normalized.start, m.normalized.end)?;
            ByteSpan::new(m.source.start, m.source.end)?;
        }
        mappings.sort_by_key(|m| {
            (
                m.normalized.start,
                m.normalized.end,
                m.source.start,
                m.source.end,
            )
        });
        Ok(Self { mappings })
    }
    pub fn map(&self, query: ByteSpan) -> Option<ByteSpan> {
        let mut hits = self.mappings.iter().filter(|m| {
            m.normalized.overlaps(query)
                || (query.start == query.end
                    && m.normalized.start <= query.start
                    && query.start <= m.normalized.end)
        });
        let first = hits.next()?;
        let mut start = first.source.start;
        let mut end = first.source.end;
        for m in hits {
            start = start.min(m.source.start);
            end = end.max(m.source.end);
        }
        Some(ByteSpan { start, end })
    }
}

#[derive(Debug, Serialize)]
pub struct ValidationReport {
    pub token_count: usize,
    pub source_bytes: u64,
    pub gaps: Vec<ByteSpan>,
    pub overlaps: Vec<ByteSpan>,
    pub covered: Vec<ByteSpan>,
    pub invalid_offsets: usize,
    pub unavailable_offsets: usize,
}
pub fn validate(tokens: &[Token], source_bytes: u64) -> ValidationReport {
    let mut spans: Vec<ByteSpan> = tokens
        .iter()
        .filter_map(|t| {
            if let TokenOffset::Valid(s) = t.offset {
                Some(s)
            } else {
                None
            }
        })
        .collect();
    spans.sort_by_key(|s| (s.start, s.end));
    let mut gaps = Vec::new();
    let mut overlaps = Vec::new();
    let mut covered = Vec::new();
    let mut cursor = 0;
    for s in &spans {
        if s.start > cursor {
            gaps.push(ByteSpan {
                start: cursor,
                end: s.start.min(source_bytes),
            });
        }
        if s.start < cursor {
            overlaps.push(ByteSpan {
                start: s.start,
                end: cursor.min(s.end),
            });
        }
        if s.end > cursor {
            covered.push(ByteSpan {
                start: s.start.max(cursor),
                end: s.end,
            });
            cursor = s.end;
        }
    }
    if cursor < source_bytes {
        gaps.push(ByteSpan {
            start: cursor,
            end: source_bytes,
        });
    }
    ValidationReport {
        token_count: tokens.len(),
        source_bytes,
        gaps,
        overlaps,
        covered,
        invalid_offsets: tokens
            .iter()
            .filter(|t| matches!(t.offset, TokenOffset::Invalid))
            .count(),
        unavailable_offsets: tokens
            .iter()
            .filter(|t| matches!(t.offset, TokenOffset::Unavailable))
            .count(),
    }
}

pub fn byte_range(span: ByteSpan) -> Range<u64> {
    span.start..span.end
}
