//! Incremental byte-level tokenization with bounded cross-chunk state.
use std::collections::HashMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub id: u32,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    InvalidUtf8 { offset: u64 },
    IncompleteUtf8 { offset: u64 },
    Finalized,
    ValidationAfterInput,
    InputLimit { limit: u64 },
}
impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 { offset } => write!(f, "invalid UTF-8 at byte offset {offset}"),
            Self::IncompleteUtf8 { offset } => {
                write!(f, "incomplete UTF-8 sequence at byte offset {offset}")
            }
            Self::Finalized => f.write_str("stream has already been finalized"),
            Self::ValidationAfterInput => {
                f.write_str("UTF-8 validation must be enabled before feeding input")
            }
            Self::InputLimit { limit } => {
                write!(f, "input exceeds configured limit of {limit} bytes")
            }
        }
    }
}
impl std::error::Error for StreamError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BpeConfigError {
    ReservedResultId(u32),
    DuplicateResultId(u32),
    DuplicatePair { left: u32, right: u32 },
    UndefinedSymbol { symbol: u32, rank: u32 },
    TokenLengthOverflow,
}
impl fmt::Display for BpeConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedResultId(id) => {
                write!(f, "merge result ID {id} conflicts with a byte token ID")
            }
            Self::DuplicateResultId(id) => write!(f, "merge result ID {id} is defined twice"),
            Self::DuplicatePair { left, right } => {
                write!(f, "merge pair ({left}, {right}) is defined more than once")
            }
            Self::UndefinedSymbol { symbol, rank } => {
                write!(
                    f,
                    "merge rank {rank} references undefined or later symbol {symbol}"
                )
            }
            Self::TokenLengthOverflow => f.write_str("merged token byte length overflows usize"),
        }
    }
}
impl std::error::Error for BpeConfigError {}

/// Incremental tokenizers must preserve behavior across arbitrary feed boundaries.
/// `feed` may emit only tokens that cannot change after more bytes arrive. A failed
/// `feed` must not accept any of the supplied bytes. `finalize` resolves any retained
/// suffix and succeeds at most once. Offsets are half-open byte offsets in the original
/// input. `buffered_bytes` reports input retained by the tokenizer, not total input.
pub trait Tokenizer {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Token>, StreamError>;
    fn finalize(&mut self) -> Result<Vec<Token>, StreamError>;
    fn buffered_bytes(&self) -> usize;
}

/// Ranked BPE merges. Initial symbols are individual bytes; among available adjacent
/// pairs, the lowest-ranked merge is applied repeatedly, breaking rank ties at the
/// leftmost byte offset. Unmerged bytes use their byte value as token ID; merged IDs are
/// supplied by the caller.
#[derive(Clone, Debug)]
pub struct ByteBpe {
    ranks: HashMap<(u32, u32), (u32, u32)>,
    max_token_bytes: usize,
}
impl ByteBpe {
    /// Build a vocabulary from a valid ranked merge table.
    ///
    /// # Panics
    ///
    /// Panics if the merge table is invalid. Use [`ByteBpe::try_new`] for untrusted data.
    pub fn new(merges: &[(u32, u32, u32, u32)]) -> Self {
        Self::try_new(merges).expect("ByteBpe::new requires a valid ranked merge table")
    }
    /// Build a BPE vocabulary, rejecting duplicate definitions and forward references.
    pub fn try_new(merges: &[(u32, u32, u32, u32)]) -> Result<Self, BpeConfigError> {
        let mut ranks = HashMap::new();
        let mut lengths: HashMap<u32, usize> = (0..=255).map(|b| (b, 1)).collect();
        let mut created_at = HashMap::new();
        let mut max_token_bytes = 1;
        let mut ordered = merges.to_vec();
        ordered.sort_by_key(|m| m.2);
        for &(left, right, rank, id) in &ordered {
            if id <= 255 {
                return Err(BpeConfigError::ReservedResultId(id));
            }
            if lengths.contains_key(&id) {
                return Err(BpeConfigError::DuplicateResultId(id));
            }
            for symbol in [left, right] {
                if created_at
                    .get(&symbol)
                    .is_some_and(|created_rank| *created_rank >= rank)
                {
                    return Err(BpeConfigError::UndefinedSymbol { symbol, rank });
                }
            }
            let left_len = lengths
                .get(&left)
                .copied()
                .ok_or(BpeConfigError::UndefinedSymbol { symbol: left, rank })?;
            let right_len =
                lengths
                    .get(&right)
                    .copied()
                    .ok_or(BpeConfigError::UndefinedSymbol {
                        symbol: right,
                        rank,
                    })?;
            if ranks.contains_key(&(left, right)) {
                return Err(BpeConfigError::DuplicatePair { left, right });
            }
            let len = left_len
                .checked_add(right_len)
                .ok_or(BpeConfigError::TokenLengthOverflow)?;
            lengths.insert(id, len);
            created_at.insert(id, rank);
            max_token_bytes = max_token_bytes.max(len);
            ranks.insert((left, right), (rank, id));
        }
        Ok(Self {
            ranks,
            max_token_bytes,
        })
    }
    pub fn empty() -> Self {
        Self::new(&[])
    }
    /// Maximum number of input bytes represented by any token in this vocabulary.
    pub fn max_token_bytes(&self) -> usize {
        self.max_token_bytes
    }
    pub fn encode(&self, bytes: &[u8], base: u64) -> Vec<Token> {
        let mut nodes: Vec<(u32, usize, usize)> = bytes
            .iter()
            .enumerate()
            .map(|(i, b)| (*b as u32, i, i + 1))
            .collect();
        loop {
            let best = nodes
                .windows(2)
                .enumerate()
                .filter_map(|(i, w)| {
                    self.ranks
                        .get(&(w[0].0, w[1].0))
                        .map(|&(rank, id)| (rank, i, id))
                })
                .min_by_key(|x| (x.0, x.1));
            let Some((_, i, id)) = best else { break };
            let end = nodes[i + 1].2;
            nodes[i] = (id, nodes[i].1, end);
            nodes.remove(i + 1);
        }
        nodes
            .into_iter()
            .map(|(id, start, end)| Token {
                id,
                start: base + start as u64,
                end: base + end as u64,
            })
            .collect()
    }
}

/// Streaming BPE. It keeps enough suffix state that later input cannot change emitted
/// tokens. If the longest token spans `M` bytes, retained state after each successful
/// feed is at most `2 * (M - 1)` bytes without UTF-8 validation. Validation can retain
/// up to three additional bytes for an incomplete UTF-8 sequence. During a feed, the
/// previous retained suffix and the supplied chunk coexist until safe tokens are emitted.
pub struct BpeStream {
    tokenizer: ByteBpe,
    pending: Vec<u8>,
    offset: u64,
    total: u64,
    peak: usize,
    limit: u64,
    utf8: bool,
    finalized: bool,
}
impl BpeStream {
    pub fn new(tokenizer: ByteBpe, limit: u64) -> Self {
        Self {
            tokenizer,
            pending: Vec::new(),
            offset: 0,
            total: 0,
            peak: 0,
            limit,
            utf8: false,
            finalized: false,
        }
    }
    /// Validate UTF-8 incrementally. Call before feeding any bytes. Incomplete terminal
    /// sequences are errors on finalize; malformed bytes are rejected at the first
    /// offending absolute byte offset.
    pub fn with_utf8_validation(mut self) -> Result<Self, StreamError> {
        if self.finalized {
            return Err(StreamError::Finalized);
        }
        if self.total != 0 {
            return Err(StreamError::ValidationAfterInput);
        }
        self.utf8 = true;
        Ok(self)
    }
    pub fn input_bytes(&self) -> u64 {
        self.total
    }
    pub fn peak_buffered_bytes(&self) -> usize {
        self.peak
    }
    fn validate(&self, final_chunk: bool) -> Result<usize, StreamError> {
        if !self.utf8 {
            return Ok(self.pending.len());
        }
        match std::str::from_utf8(&self.pending) {
            Ok(_) => Ok(self.pending.len()),
            Err(e) if e.error_len().is_some() => Err(StreamError::InvalidUtf8 {
                offset: self.offset + e.valid_up_to() as u64,
            }),
            Err(e) if final_chunk => Err(StreamError::IncompleteUtf8 {
                offset: self.offset + e.valid_up_to() as u64,
            }),
            Err(e) => Ok(e.valid_up_to()),
        }
    }
    fn valid_prefix(bytes: &[u8], base: u64) -> Result<usize, StreamError> {
        match std::str::from_utf8(bytes) {
            Ok(_) => Ok(bytes.len()),
            Err(e) if e.error_len().is_some() => Err(StreamError::InvalidUtf8 {
                offset: base + e.valid_up_to() as u64,
            }),
            Err(e) => Ok(e.valid_up_to()),
        }
    }
    fn validate_feed(&self, bytes: &[u8]) -> Result<usize, StreamError> {
        if !self.utf8 {
            return Ok(self.pending.len() + bytes.len());
        }

        let valid_pending = self.validate(false)?;
        let incomplete_len = self.pending.len() - valid_pending;
        if incomplete_len == 0 {
            let valid_input = Self::valid_prefix(bytes, self.offset + self.pending.len() as u64)?;
            return Ok(self.pending.len() + valid_input);
        }

        let lead = self.pending[valid_pending];
        let sequence_len = match lead {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => unreachable!("an incomplete valid UTF-8 suffix starts with a lead byte"),
        };
        let needed = sequence_len - incomplete_len;
        let prefix_len = bytes.len().min(needed);
        let mut sequence = [0; 4];
        sequence[..incomplete_len].copy_from_slice(&self.pending[valid_pending..]);
        sequence[incomplete_len..incomplete_len + prefix_len].copy_from_slice(&bytes[..prefix_len]);
        if let Err(error) = std::str::from_utf8(&sequence[..incomplete_len + prefix_len]) {
            if error.error_len().is_some() {
                return Err(StreamError::InvalidUtf8 {
                    offset: self.offset + valid_pending as u64 + error.valid_up_to() as u64,
                });
            }
            return Ok(valid_pending);
        }

        let valid_remainder = Self::valid_prefix(
            &bytes[prefix_len..],
            self.offset + self.pending.len() as u64 + prefix_len as u64,
        )?;
        Ok(self.pending.len() + prefix_len + valid_remainder)
    }
}
impl Tokenizer for BpeStream {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Token>, StreamError> {
        if self.finalized {
            return Err(StreamError::Finalized);
        }
        let new_total = self
            .total
            .checked_add(bytes.len() as u64)
            .ok_or(StreamError::InputLimit { limit: self.limit })?;
        if new_total > self.limit {
            return Err(StreamError::InputLimit { limit: self.limit });
        }
        let valid = self.validate_feed(bytes)?;
        self.pending.extend_from_slice(bytes);
        self.total = new_total;
        self.peak = self.peak.max(self.pending.len());
        let keep = self.tokenizer.max_token_bytes.saturating_sub(1);
        let safe = valid.saturating_sub(keep);
        if safe == 0 {
            return Ok(Vec::new());
        }
        let all = self.tokenizer.encode(&self.pending, self.offset);
        let split = self.offset + safe as u64;
        let count = all.iter().take_while(|t| t.end <= split).count();
        let emitted = all[..count].to_vec();
        let consumed = emitted.last().map_or(0, |t| (t.end - self.offset) as usize);
        self.pending.drain(..consumed);
        self.offset += consumed as u64;
        Ok(emitted)
    }
    fn finalize(&mut self) -> Result<Vec<Token>, StreamError> {
        if self.finalized {
            return Err(StreamError::Finalized);
        }
        self.validate(true)?;
        let out = self.tokenizer.encode(&self.pending, self.offset);
        self.offset += self.pending.len() as u64;
        self.pending.clear();
        self.finalized = true;
        Ok(out)
    }
    fn buffered_bytes(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(data: &[u8], chunk: usize, bpe: ByteBpe) -> Vec<Token> {
        let mut s = BpeStream::new(bpe, 10000);
        let mut out = Vec::new();
        for c in data.chunks(chunk) {
            out.extend(s.feed(c).unwrap())
        }
        out.extend(s.finalize().unwrap());
        out
    }
    #[test]
    fn merges_cross_chunks_and_offsets_are_stable() {
        let b = ByteBpe::new(&[
            (b'a' as u32, b'b' as u32, 0, 300),
            (300, b'c' as u32, 1, 301),
        ]);
        let data = b"abcabx";
        let expected = run(data, 99, b.clone());
        assert_eq!(expected, run(data, 1, b.clone()));
        assert_eq!(
            expected.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![301, 300, b'x' as u32]
        );
        assert_eq!((expected[0].start, expected[0].end), (0, 3));
    }

    #[test]
    fn equal_rank_merges_use_the_leftmost_pair() {
        let bpe = ByteBpe::new(&[
            (b'a' as u32, b'b' as u32, 0, 300),
            (b'b' as u32, b'c' as u32, 0, 301),
        ]);
        let whole = run(b"abc", 3, bpe.clone());
        assert_eq!(whole, run(b"abc", 1, bpe));
        assert_eq!(
            whole.iter().map(|token| token.id).collect::<Vec<_>>(),
            vec![300, b'c' as u32]
        );
    }
    #[test]
    fn utf8_errors_are_explicit() {
        let mut s = BpeStream::new(ByteBpe::empty(), 20)
            .with_utf8_validation()
            .unwrap();
        assert!(s.feed(&[0xe2]).unwrap().is_empty());
        assert!(matches!(
            s.finalize(),
            Err(StreamError::IncompleteUtf8 { offset: 0 })
        ));
        assert!(s.feed(&[0x82]).unwrap().is_empty());
        let tokens = s.feed(&[0xac]).unwrap();
        assert_eq!(tokens.len(), 3);
        assert_eq!((tokens[0].start, tokens[2].end), (0, 3));
        assert!(s.finalize().unwrap().is_empty());
        let mut s = BpeStream::new(ByteBpe::empty(), 20)
            .with_utf8_validation()
            .unwrap();
        assert!(matches!(
            s.feed(&[0xff]),
            Err(StreamError::InvalidUtf8 { offset: 0 })
        ));
    }

    #[test]
    fn invalid_utf8_feed_is_rejected_atomically_and_can_be_retried() {
        let mut stream = BpeStream::new(ByteBpe::empty(), 20)
            .with_utf8_validation()
            .unwrap();
        assert_eq!(
            stream.feed(b"a\xe2").unwrap(),
            vec![Token {
                id: 97,
                start: 0,
                end: 1
            }]
        );
        assert_eq!(stream.buffered_bytes(), 1);
        assert!(matches!(
            stream.feed(b"("),
            Err(StreamError::InvalidUtf8 { offset: 1 })
        ));
        assert_eq!(stream.input_bytes(), 2);
        assert_eq!(stream.buffered_bytes(), 1);
        assert_eq!(
            stream.feed(b"\x82\xac").unwrap(),
            vec![
                Token {
                    id: 0xe2,
                    start: 1,
                    end: 2
                },
                Token {
                    id: 0x82,
                    start: 2,
                    end: 3
                },
                Token {
                    id: 0xac,
                    start: 3,
                    end: 4
                },
            ]
        );
        assert!(stream.finalize().unwrap().is_empty());
    }

    #[test]
    fn utf8_validation_cannot_be_enabled_after_input() {
        let mut stream = BpeStream::new(ByteBpe::empty(), 20);
        assert_eq!(stream.feed(b"a").unwrap().len(), 1);
        assert!(matches!(
            stream.with_utf8_validation(),
            Err(StreamError::ValidationAfterInput)
        ));
    }

    #[test]
    fn merge_table_rejects_forward_references_and_duplicate_symbols() {
        assert!(matches!(
            ByteBpe::try_new(&[(300, b'c' as u32, 0, 301)]),
            Err(BpeConfigError::UndefinedSymbol {
                symbol: 300,
                rank: 0
            })
        ));
        assert!(matches!(
            ByteBpe::try_new(&[
                (b'a' as u32, b'b' as u32, 0, 300),
                (b'b' as u32, b'c' as u32, 1, 300),
            ]),
            Err(BpeConfigError::DuplicateResultId(300))
        ));
    }
}
