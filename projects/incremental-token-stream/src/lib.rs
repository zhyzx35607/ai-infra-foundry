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
    InputLimit { limit: u64 },
}
impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for StreamError {}

/// Incremental tokenizers must preserve behavior across arbitrary feed boundaries.
/// `feed` may emit only tokens that cannot change after more bytes arrive. `finalize`
/// resolves any retained suffix. Offsets are half-open byte offsets in the original input.
pub trait Tokenizer {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Token>, StreamError>;
    fn finalize(&mut self) -> Result<Vec<Token>, StreamError>;
    fn buffered_bytes(&self) -> usize;
}

/// Ranked BPE merges. Initial symbols are individual bytes; among available adjacent
/// pairs, the lowest-ranked merge is applied repeatedly. Unmerged bytes use their byte
/// value as token ID; merged IDs are supplied by the caller.
#[derive(Clone, Debug)]
pub struct ByteBpe {
    ranks: HashMap<(u32, u32), (u32, u32)>,
    max_token_bytes: usize,
}
impl ByteBpe {
    pub fn new(merges: &[(u32, u32, u32, u32)]) -> Self {
        let mut ranks = HashMap::new();
        let mut lengths: HashMap<u32, usize> = (0..=255).map(|b| (b, 1)).collect();
        let mut max_token_bytes = 1;
        let mut ordered = merges.to_vec();
        ordered.sort_by_key(|m| m.2);
        for &(left, right, rank, id) in &ordered {
            let len = lengths.get(&left).copied().unwrap_or(1)
                + lengths.get(&right).copied().unwrap_or(1);
            lengths.insert(id, len);
            max_token_bytes = max_token_bytes.max(len);
            ranks.insert((left, right), (rank, id));
        }
        Self {
            ranks,
            max_token_bytes,
        }
    }
    pub fn empty() -> Self {
        Self::new(&[])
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
                .min_by_key(|x| x.0);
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

/// Streaming BPE. The uncommitted suffix is bounded by the longest merge token minus
/// one byte, ensuring a later chunk cannot alter emitted tokens.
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
    /// Validate UTF-8 incrementally. Incomplete terminal sequences are errors on finalize;
    /// malformed bytes are rejected at the first offending absolute byte offset.
    pub fn with_utf8_validation(mut self) -> Self {
        self.utf8 = true;
        self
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
}
impl Tokenizer for BpeStream {
    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Token>, StreamError> {
        if self.finalized {
            return Err(StreamError::Finalized);
        }
        if self
            .offset
            .saturating_add(self.pending.len() as u64)
            .saturating_add(bytes.len() as u64)
            > self.limit
        {
            return Err(StreamError::InputLimit { limit: self.limit });
        }
        self.pending.extend_from_slice(bytes);
        self.total += bytes.len() as u64;
        self.peak = self.peak.max(self.pending.len());
        let valid = self.validate(false)?;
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
    fn utf8_errors_are_explicit() {
        let mut s = BpeStream::new(ByteBpe::empty(), 20).with_utf8_validation();
        assert!(s.feed(&[0xe2]).unwrap().is_empty());
        assert!(matches!(
            s.finalize(),
            Err(StreamError::IncompleteUtf8 { offset: 0 })
        ));
        let mut s = BpeStream::new(ByteBpe::empty(), 20).with_utf8_validation();
        assert!(matches!(
            s.feed(&[0xff]),
            Err(StreamError::InvalidUtf8 { offset: 0 })
        ));
    }
}
