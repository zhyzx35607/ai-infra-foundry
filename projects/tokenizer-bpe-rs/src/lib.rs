use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Merge { pub left: u32, pub right: u32, pub id: u32 }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub format: String,
    pub version: u32,
    pub base_vocab_size: u32,
    pub vocab_size: u32,
    pub pre_tokenizer: String,
    pub merges: Vec<Merge>,
}

impl Artifact {
    pub fn validate(&self) -> Result<(), String> {
        if self.format != "byte-level-bpe" || self.version != FORMAT_VERSION { return Err("unsupported artifact format or version".into()); }
        if self.base_vocab_size != 256 || self.pre_tokenizer != "utf8-whitespace-v1" { return Err("unsupported base vocabulary or pre-tokenizer".into()); }
        if self.vocab_size != 256 + self.merges.len() as u32 { return Err("vocabulary size does not match merge count".into()); }
        for (index, merge) in self.merges.iter().enumerate() {
            let expected = 256 + index as u32;
            if merge.id != expected || merge.left >= expected || merge.right >= expected { return Err(format!("invalid merge at rank {index}")); }
        }
        Ok(())
    }

    pub fn encode(&self, input: &[u8]) -> Vec<u32> {
        let mut out = Vec::new();
        for piece in byte_pretokens(input) {
            let mut ids: Vec<u32> = piece.iter().map(|byte| u32::from(*byte)).collect();
            for merge in &self.merges {
                let mut next = Vec::with_capacity(ids.len());
                let mut index = 0;
                while index < ids.len() {
                    if index + 1 < ids.len() && ids[index] == merge.left && ids[index + 1] == merge.right {
                        next.push(merge.id); index += 2;
                    } else { next.push(ids[index]); index += 1; }
                }
                ids = next;
            }
            out.extend(ids);
        }
        out
    }

    pub fn decode(&self, ids: &[u32]) -> Result<Vec<u8>, String> {
        let mut pieces: Vec<Vec<u8>> = (0..256).map(|byte| vec![byte as u8]).collect();
        for merge in &self.merges {
            let mut bytes = pieces[merge.left as usize].clone();
            bytes.extend_from_slice(&pieces[merge.right as usize]);
            pieces.push(bytes);
        }
        let mut output = Vec::new();
        for &id in ids { let piece = pieces.get(id as usize).ok_or_else(|| format!("unknown token id {id}"))?; output.extend_from_slice(piece); }
        Ok(output)
    }
}

fn byte_pretokens(input: &[u8]) -> Vec<&[u8]> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < input.len() {
        if input[index].is_ascii_whitespace() {
            if start < index { pieces.push(&input[start..index]); }
            pieces.push(&input[index..index + 1]);
            index += 1;
            start = index;
        } else { index += 1; }
    }
    if start < input.len() { pieces.push(&input[start..]); }
    pieces
}

#[derive(Clone, Copy, Debug)]
pub struct CorpusLimits { pub max_lines: usize, pub max_bytes: usize, pub max_line_bytes: usize }

pub fn read_corpus<R: BufRead>(reader: R, limits: CorpusLimits) -> io::Result<Vec<Vec<u8>>> {
    let mut lines = Vec::new();
    let mut total = 0usize;
    for line in reader.split(b'\n') {
        if lines.len() >= limits.max_lines { break; }
        let mut line = line?;
        if line.len() > limits.max_line_bytes { line.truncate(limits.max_line_bytes); }
        if total >= limits.max_bytes { break; }
        line.truncate(line.len().min(limits.max_bytes - total));
        total += line.len();
        lines.push(line);
    }
    Ok(lines)
}

fn units(bytes: &[u8]) -> Vec<Vec<u32>> {
    byte_pretokens(bytes).into_iter().map(|piece| piece.iter().map(|byte| u32::from(*byte)).collect()).collect()
}

pub fn train(corpus: &[Vec<u8>], vocab_limit: u32, min_frequency: u64) -> Artifact {
    let mut sequences: Vec<Vec<Vec<u32>>> = corpus.iter().map(|line| units(line)).collect();
    let mut merges = Vec::new();
    while 256 + (merges.len() as u32) < vocab_limit {
        let mut counts = BTreeMap::<(u32, u32), u64>::new();
        for sequence in sequences.iter().flatten() { for pair in sequence.windows(2) { *counts.entry((pair[0], pair[1])).or_default() += 1; } }
        let best = counts.into_iter().filter(|(_, count)| *count >= min_frequency).max_by(|(pair_a, count_a), (pair_b, count_b)| count_a.cmp(count_b).then_with(|| pair_b.cmp(pair_a)));
        let Some(((left, right), _)) = best else { break };
        let id = 256 + merges.len() as u32;
        for sequence in sequences.iter_mut().flatten() {
            let mut next = Vec::with_capacity(sequence.len()); let mut i = 0;
            while i < sequence.len() { if i + 1 < sequence.len() && sequence[i] == left && sequence[i + 1] == right { next.push(id); i += 2; } else { next.push(sequence[i]); i += 1; } }
            *sequence = next;
        }
        merges.push(Merge { left, right, id });
    }
    Artifact { format: "byte-level-bpe".into(), version: FORMAT_VERSION, base_vocab_size: 256, vocab_size: 256 + merges.len() as u32, pre_tokenizer: "utf8-whitespace-v1".into(), merges }
}

pub fn seeded_corpus(seed: u64, lines: usize, line_bytes: usize) -> Vec<Vec<u8>> {
    let alphabet = b"the quick brown fox jumps over the lazy dog\n";
    let mut state = seed;
    (0..lines).map(|_| (0..line_bytes).map(|_| { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); alphabet[(state >> 32) as usize % alphabet.len()] }).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_training_roundtrips_arbitrary_bytes() {
        let corpus = vec![b"abab abab\n".to_vec(), b"abababa".to_vec()];
        let first = train(&corpus, 270, 2); let second = train(&corpus, 270, 2);
        assert_eq!(first, second); first.validate().unwrap();
        let bytes = b"abab\xff\n"; assert_eq!(first.decode(&first.encode(bytes)).unwrap(), bytes);
    }
    #[test]
    fn corpus_limits_are_enforced_on_stream() {
        let rows = read_corpus(&b"abcd\nefgh\n"[..], CorpusLimits { max_lines: 2, max_bytes: 6, max_line_bytes: 3 }).unwrap();
        assert_eq!(rows, vec![b"abc".to_vec(), b"efg".to_vec()]);
    }
}
