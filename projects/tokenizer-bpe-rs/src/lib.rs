use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::{self, BufRead};

pub mod format;

pub const FORMAT_VERSION: u32 = 1;
const BASE_VOCAB_SIZE: u32 = 256;
const NO_NODE: u32 = u32::MAX;
const DEAD_TOKEN: u32 = u32::MAX;
const PRE_TOKENIZER: &str = "utf8-whitespace-v1";

type Pair = (u32, u32);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    pub left: u32,
    pub right: u32,
    pub id: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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
        if self.format != "byte-level-bpe" || self.version != FORMAT_VERSION {
            return Err("unsupported artifact format or version".into());
        }
        if self.base_vocab_size != BASE_VOCAB_SIZE || self.pre_tokenizer != PRE_TOKENIZER {
            return Err("unsupported base vocabulary or pre-tokenizer".into());
        }

        let merge_count = u32::try_from(self.merges.len())
            .map_err(|_| "merge count exceeds the supported vocabulary size")?;
        let expected_vocab_size = BASE_VOCAB_SIZE
            .checked_add(merge_count)
            .ok_or_else(|| "vocabulary size overflows the supported format".to_string())?;
        if self.vocab_size != expected_vocab_size {
            return Err("vocabulary size does not match merge count".into());
        }

        let mut seen_pairs = HashSet::with_capacity(self.merges.len());
        for (index, merge) in self.merges.iter().enumerate() {
            let index = u32::try_from(index)
                .map_err(|_| "merge count exceeds the supported vocabulary size")?;
            let expected_id = BASE_VOCAB_SIZE
                .checked_add(index)
                .ok_or_else(|| "merge ID overflows the supported format".to_string())?;
            if merge.id != expected_id || merge.left >= expected_id || merge.right >= expected_id {
                return Err(format!("invalid merge at rank {index}"));
            }
            if !seen_pairs.insert((merge.left, merge.right)) {
                return Err(format!("duplicate merge pair at rank {index}"));
            }
        }
        Ok(())
    }

    /// Encode bytes with a freshly constructed rank table.
    ///
    /// Callers encoding many inputs should build an [`Encoder`] once and reuse it.
    pub fn encode(&self, input: &[u8]) -> Vec<u32> {
        Encoder::from_artifact(self).encode(input)
    }

    pub fn decode(&self, ids: &[u32]) -> Result<Vec<u8>, String> {
        self.validate()?;

        let mut output = Vec::new();
        let mut pending = Vec::new();
        for &id in ids {
            pending.push(id);
            while let Some(next_id) = pending.pop() {
                if next_id < BASE_VOCAB_SIZE {
                    output.push(next_id as u8);
                    continue;
                }

                let merge_index = (next_id - BASE_VOCAB_SIZE) as usize;
                let merge = self
                    .merges
                    .get(merge_index)
                    .ok_or_else(|| format!("unknown token id {next_id}"))?;
                pending.push(merge.right);
                pending.push(merge.left);
            }
        }
        Ok(output)
    }
}

#[derive(Clone, Copy)]
struct RankedMerge {
    rank: usize,
    id: u32,
}

/// A reusable byte-level BPE encoder.
///
/// It stores a pair-to-rank table and applies the lowest-ranked available pair
/// first. `Artifact::encode` remains convenient for one-off calls, while this
/// type avoids rebuilding the lookup table when encoding a corpus.
pub struct Encoder {
    merge_ranks: HashMap<Pair, RankedMerge>,
}

impl Encoder {
    pub fn new(artifact: &Artifact) -> Result<Self, String> {
        artifact.validate()?;
        Ok(Self::from_artifact(artifact))
    }

    fn from_artifact(artifact: &Artifact) -> Self {
        let mut merge_ranks = HashMap::with_capacity(artifact.merges.len());
        for (rank, merge) in artifact.merges.iter().enumerate() {
            merge_ranks
                .entry((merge.left, merge.right))
                .or_insert(RankedMerge { rank, id: merge.id });
        }
        Self { merge_ranks }
    }

    pub fn encode(&self, input: &[u8]) -> Vec<u32> {
        if self.merge_ranks.is_empty() {
            return input.iter().map(|&byte| u32::from(byte)).collect();
        }

        let mut output = Vec::with_capacity(input.len());
        for_each_pretoken(input, |piece| {
            if piece.len() == 1 && piece[0].is_ascii_whitespace() {
                output.push(u32::from(piece[0]));
            } else {
                self.encode_piece(piece, &mut output);
            }
        });
        output
    }

    fn encode_piece(&self, piece: &[u8], output: &mut Vec<u32>) {
        if piece.len() < 2 {
            output.extend(piece.iter().map(|&byte| u32::from(byte)));
            return;
        }

        let mut nodes: Vec<EncodingNode> = piece
            .iter()
            .enumerate()
            .map(|(index, &byte)| EncodingNode {
                id: u32::from(byte),
                previous: index.checked_sub(1).unwrap_or(NO_ENCODING_NODE),
                next: if index + 1 < piece.len() {
                    index + 1
                } else {
                    NO_ENCODING_NODE
                },
                generation: 0,
            })
            .collect();

        let mut candidates = BinaryHeap::new();
        for index in 0..nodes.len().saturating_sub(1) {
            push_encoding_candidate(index, &nodes, &self.merge_ranks, &mut candidates);
        }

        while let Some(candidate) = candidates.pop() {
            let left = candidate.position;
            if nodes[left].id == DEAD_TOKEN || nodes[left].generation != candidate.generation {
                continue;
            }
            let right = nodes[left].next;
            if right == NO_ENCODING_NODE || nodes[right].id == DEAD_TOKEN {
                continue;
            }
            let pair = (nodes[left].id, nodes[right].id);
            let Some(merge) = self.merge_ranks.get(&pair).copied() else {
                continue;
            };
            if merge.rank != candidate.rank {
                continue;
            }

            let previous = nodes[left].previous;
            let after = nodes[right].next;
            nodes[left].id = merge.id;
            nodes[left].next = after;
            nodes[left].generation = nodes[left].generation.wrapping_add(1);
            nodes[right].id = DEAD_TOKEN;
            nodes[right].previous = NO_ENCODING_NODE;
            nodes[right].next = NO_ENCODING_NODE;
            nodes[right].generation = nodes[right].generation.wrapping_add(1);
            if after != NO_ENCODING_NODE {
                nodes[after].previous = left;
            }

            if previous != NO_ENCODING_NODE {
                nodes[previous].generation = nodes[previous].generation.wrapping_add(1);
                push_encoding_candidate(previous, &nodes, &self.merge_ranks, &mut candidates);
            }
            push_encoding_candidate(left, &nodes, &self.merge_ranks, &mut candidates);
        }

        let mut index = 0;
        while index != NO_ENCODING_NODE {
            output.push(nodes[index].id);
            index = nodes[index].next;
        }
    }
}

const NO_ENCODING_NODE: usize = usize::MAX;

struct EncodingNode {
    id: u32,
    previous: usize,
    next: usize,
    generation: u64,
}

#[derive(Eq, PartialEq)]
struct EncodingCandidate {
    rank: usize,
    position: usize,
    generation: u64,
}

impl Ord for EncodingCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .rank
            .cmp(&self.rank)
            .then_with(|| other.position.cmp(&self.position))
            .then_with(|| self.generation.cmp(&other.generation))
    }
}

impl PartialOrd for EncodingCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn push_encoding_candidate(
    position: usize,
    nodes: &[EncodingNode],
    merge_ranks: &HashMap<Pair, RankedMerge>,
    candidates: &mut BinaryHeap<EncodingCandidate>,
) {
    let right = nodes[position].next;
    if nodes[position].id == DEAD_TOKEN || right == NO_ENCODING_NODE {
        return;
    }
    if let Some(merge) = merge_ranks.get(&(nodes[position].id, nodes[right].id)) {
        candidates.push(EncodingCandidate {
            rank: merge.rank,
            position,
            generation: nodes[position].generation,
        });
    }
}

#[derive(Clone, Copy)]
struct TrainingNode {
    id: u32,
    previous: u32,
    next: u32,
    occurrence_previous: u32,
    occurrence_next: u32,
    sequence: u32,
}

struct PairBucket {
    head: u32,
    count: u64,
    occurrences: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct PairCandidate {
    pair: Pair,
    count: u64,
}

impl Ord for PairCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        self.count
            .cmp(&other.count)
            .then_with(|| other.pair.cmp(&self.pair))
    }
}

impl PartialOrd for PairCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn train(corpus: &[Vec<u8>], vocab_limit: u32, min_frequency: u64) -> Artifact {
    let target_vocab_size = vocab_limit.min(u32::MAX);
    if target_vocab_size <= BASE_VOCAB_SIZE {
        return make_artifact(Vec::new());
    }

    // Repeated pre-tokens share one mutable sequence. Their corpus frequency
    // weights every pair count, matching expansion into individual records.
    let mut pretoken_counts: HashMap<&[u8], u64> = HashMap::new();
    for record in corpus {
        for_each_pretoken(record, |piece| {
            if piece.len() > 1 {
                let count = pretoken_counts.entry(piece).or_default();
                *count = count.saturating_add(1);
            }
        });
    }

    let mut unique_pretokens: Vec<(&[u8], u64)> = pretoken_counts.into_iter().collect();
    unique_pretokens.sort_unstable_by(|left, right| left.0.cmp(right.0));

    let total_nodes = unique_pretokens.iter().fold(0usize, |total, (piece, _)| {
        total.saturating_add(piece.len())
    });
    let mut nodes = Vec::with_capacity(total_nodes);
    let mut sequence_weights = Vec::with_capacity(unique_pretokens.len());
    let mut buckets: HashMap<Pair, PairBucket> = HashMap::new();

    for (piece, weight) in unique_pretokens {
        let sequence = u32::try_from(sequence_weights.len())
            .expect("training corpus has more unique pre-tokens than supported");
        let start = u32::try_from(nodes.len())
            .expect("training corpus exceeds the supported node index range");
        sequence_weights.push(weight);
        for (offset, &byte) in piece.iter().enumerate() {
            let node_index = u32::try_from(nodes.len())
                .expect("training corpus exceeds the supported node index range");
            let previous = if offset == 0 { NO_NODE } else { node_index - 1 };
            let next = if offset + 1 == piece.len() {
                NO_NODE
            } else {
                node_index + 1
            };
            nodes.push(TrainingNode {
                id: u32::from(byte),
                previous,
                next,
                occurrence_previous: NO_NODE,
                occurrence_next: NO_NODE,
                sequence,
            });
        }
        for offset in 0..piece.len() - 1 {
            let left = start + offset as u32;
            add_pair_occurrence(left, &mut nodes, &sequence_weights, &mut buckets);
        }
    }

    let mut candidates = BinaryHeap::with_capacity(buckets.len());
    for (&pair, bucket) in &buckets {
        candidates.push(PairCandidate {
            pair,
            count: bucket.count,
        });
    }

    let mut merges = Vec::new();
    let mut dirty_pairs = HashSet::new();
    while merges.len() < (target_vocab_size - BASE_VOCAB_SIZE) as usize {
        let best = loop {
            let Some(candidate) = candidates.pop() else {
                break None;
            };
            let current_count = buckets.get(&candidate.pair).map(|bucket| bucket.count);
            if current_count == Some(candidate.count) {
                break Some(candidate);
            }
        };
        let Some(best) = best else { break };
        if best.count < min_frequency {
            break;
        }

        let id = BASE_VOCAB_SIZE + merges.len() as u32;
        let mut starts = Vec::with_capacity(
            buckets
                .get(&best.pair)
                .map(|bucket| bucket.occurrences)
                .unwrap_or_default(),
        );
        let mut occurrence = buckets[&best.pair].head;
        while occurrence != NO_NODE {
            starts.push(occurrence);
            occurrence = nodes[occurrence as usize].occurrence_next;
        }
        starts.sort_unstable();

        for left in starts {
            let right = nodes[left as usize].next;
            if nodes[left as usize].id == DEAD_TOKEN || right == NO_NODE {
                continue;
            }
            if (nodes[left as usize].id, nodes[right as usize].id) != best.pair {
                continue;
            }

            let previous = nodes[left as usize].previous;
            let after = nodes[right as usize].next;
            if previous != NO_NODE {
                remove_pair_occurrence(
                    previous,
                    &mut nodes,
                    &sequence_weights,
                    &mut buckets,
                    &mut dirty_pairs,
                );
            }
            remove_pair_occurrence(
                left,
                &mut nodes,
                &sequence_weights,
                &mut buckets,
                &mut dirty_pairs,
            );
            remove_pair_occurrence(
                right,
                &mut nodes,
                &sequence_weights,
                &mut buckets,
                &mut dirty_pairs,
            );

            nodes[left as usize].id = id;
            nodes[left as usize].next = after;
            if after != NO_NODE {
                nodes[after as usize].previous = left;
            }
            nodes[right as usize].id = DEAD_TOKEN;
            nodes[right as usize].previous = NO_NODE;
            nodes[right as usize].next = NO_NODE;

            if previous != NO_NODE {
                add_pair_occurrence(previous, &mut nodes, &sequence_weights, &mut buckets);
            }
            add_pair_occurrence(left, &mut nodes, &sequence_weights, &mut buckets);
        }

        merges.push(Merge {
            left: best.pair.0,
            right: best.pair.1,
            id,
        });

        for pair in dirty_pairs.drain() {
            if let Some(bucket) = buckets.get(&pair) {
                candidates.push(PairCandidate {
                    pair,
                    count: bucket.count,
                });
            }
        }
    }

    make_artifact(merges)
}

fn add_pair_occurrence(
    left: u32,
    nodes: &mut [TrainingNode],
    sequence_weights: &[u64],
    buckets: &mut HashMap<Pair, PairBucket>,
) {
    let left_index = left as usize;
    let right = nodes[left_index].next;
    if right == NO_NODE {
        return;
    }

    let pair = (nodes[left_index].id, nodes[right as usize].id);
    let old_head = buckets
        .get(&pair)
        .map(|bucket| bucket.head)
        .unwrap_or(NO_NODE);
    nodes[left_index].occurrence_previous = NO_NODE;
    nodes[left_index].occurrence_next = old_head;
    if old_head != NO_NODE {
        nodes[old_head as usize].occurrence_previous = left;
    }

    let weight = sequence_weights[nodes[left_index].sequence as usize];
    let bucket = buckets.entry(pair).or_insert(PairBucket {
        head: left,
        count: 0,
        occurrences: 0,
    });
    bucket.head = left;
    bucket.count = bucket.count.saturating_add(weight);
    bucket.occurrences += 1;
}

fn remove_pair_occurrence(
    left: u32,
    nodes: &mut [TrainingNode],
    sequence_weights: &[u64],
    buckets: &mut HashMap<Pair, PairBucket>,
    dirty_pairs: &mut HashSet<Pair>,
) {
    let left_index = left as usize;
    let right = nodes[left_index].next;
    if right == NO_NODE {
        return;
    }

    let pair = (nodes[left_index].id, nodes[right as usize].id);
    let previous_occurrence = nodes[left_index].occurrence_previous;
    let next_occurrence = nodes[left_index].occurrence_next;
    if previous_occurrence != NO_NODE {
        nodes[previous_occurrence as usize].occurrence_next = next_occurrence;
    }
    if next_occurrence != NO_NODE {
        nodes[next_occurrence as usize].occurrence_previous = previous_occurrence;
    }

    let weight = sequence_weights[nodes[left_index].sequence as usize];
    let remove_bucket = {
        let bucket = buckets
            .get_mut(&pair)
            .expect("live pair occurrence must have a frequency bucket");
        if previous_occurrence == NO_NODE {
            bucket.head = next_occurrence;
        }
        bucket.count -= weight;
        bucket.occurrences -= 1;
        bucket.count == 0
    };
    nodes[left_index].occurrence_previous = NO_NODE;
    nodes[left_index].occurrence_next = NO_NODE;
    if remove_bucket {
        buckets.remove(&pair);
    }
    dirty_pairs.insert(pair);
}

fn make_artifact(merges: Vec<Merge>) -> Artifact {
    Artifact {
        format: "byte-level-bpe".into(),
        version: FORMAT_VERSION,
        base_vocab_size: BASE_VOCAB_SIZE,
        vocab_size: BASE_VOCAB_SIZE + merges.len() as u32,
        pre_tokenizer: PRE_TOKENIZER.into(),
        merges,
    }
}

fn for_each_pretoken<'a>(input: &'a [u8], mut f: impl FnMut(&'a [u8])) {
    let mut start = 0;
    for (index, byte) in input.iter().enumerate() {
        if byte.is_ascii_whitespace() {
            if start < index {
                f(&input[start..index]);
            }
            f(&input[index..index + 1]);
            start = index + 1;
        }
    }
    if start < input.len() {
        f(&input[start..]);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CorpusLimits {
    pub max_lines: usize,
    pub max_bytes: usize,
    pub max_line_bytes: usize,
}

pub fn read_corpus<R: BufRead>(reader: R, limits: CorpusLimits) -> io::Result<Vec<Vec<u8>>> {
    let mut lines = Vec::new();
    let mut total = 0usize;
    let mut reader = reader;

    while lines.len() < limits.max_lines && total < limits.max_bytes {
        let mut line = Vec::new();
        let mut record_started = false;
        let mut reached_eof = false;

        loop {
            let buffer = reader.fill_buf()?;
            if buffer.is_empty() {
                reached_eof = true;
                break;
            }

            let newline = buffer.iter().position(|&byte| byte == b'\n');
            let data_length = newline.unwrap_or(buffer.len());
            if data_length != 0 || newline.is_some() {
                record_started = true;
            }

            let line_capacity = limits.max_line_bytes.saturating_sub(line.len());
            let corpus_capacity = (limits.max_bytes - total).saturating_sub(line.len());
            let copy_length = data_length.min(line_capacity).min(corpus_capacity);
            line.extend_from_slice(&buffer[..copy_length]);

            let consumed = data_length + usize::from(newline.is_some());
            reader.consume(consumed);
            if newline.is_some() {
                break;
            }
        }

        if !record_started {
            break;
        }
        total += line.len();
        lines.push(line);
        if reached_eof {
            break;
        }
    }
    Ok(lines)
}

pub fn seeded_corpus(seed: u64, lines: usize, line_bytes: usize) -> Vec<Vec<u8>> {
    let alphabet = b"the quick brown fox jumps over the lazy dog\n";
    let mut state = seed;
    (0..lines)
        .map(|_| {
            (0..line_bytes)
                .map(|_| {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    alphabet[(state >> 32) as usize % alphabet.len()]
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_training_roundtrips_arbitrary_bytes() {
        let corpus = vec![b"abab abab\n".to_vec(), b"abababa".to_vec()];
        let first = train(&corpus, 270, 2);
        let second = train(&corpus, 270, 2);
        assert_eq!(first, second);
        first.validate().unwrap();
        let bytes = b"abab\xff\n";
        assert_eq!(first.decode(&first.encode(bytes)).unwrap(), bytes);
    }

    #[test]
    fn corpus_limits_are_enforced_on_stream() {
        let rows = read_corpus(
            &b"abcd\nefgh\n"[..],
            CorpusLimits {
                max_lines: 2,
                max_bytes: 6,
                max_line_bytes: 3,
            },
        )
        .unwrap();
        assert_eq!(rows, vec![b"abc".to_vec(), b"efg".to_vec()]);
    }

    #[test]
    fn oversized_records_are_drained_without_losing_following_records() {
        let input = [vec![b'x'; 1_000_000], b"\nnext\n".to_vec()].concat();
        let rows = read_corpus(
            &input[..],
            CorpusLimits {
                max_lines: 2,
                max_bytes: 16,
                max_line_bytes: 4,
            },
        )
        .unwrap();
        assert_eq!(rows, vec![b"xxxx".to_vec(), b"next".to_vec()]);
    }

    #[test]
    fn equal_frequency_pairs_choose_lexicographically_first() {
        let artifact = train(&[b"ab ac".to_vec()], 257, 1);
        assert_eq!(
            artifact.merges[0],
            Merge {
                left: b'a' as u32,
                right: b'b' as u32,
                id: 256
            }
        );
    }

    #[test]
    fn encoder_matches_rank_order_with_overlapping_pairs() {
        let artifact = train(&[b"aaaa aaaa".to_vec()], 260, 1);
        let encoder = Encoder::new(&artifact).unwrap();
        for input in [b"aaaa".as_slice(), b"aaaaa", b"aaaaaa", b"a aa aa"] {
            assert_eq!(encoder.encode(input), reference_encode(&artifact, input));
        }
    }

    fn reference_encode(artifact: &Artifact, input: &[u8]) -> Vec<u32> {
        let mut output = Vec::new();
        for_each_pretoken(input, |piece| {
            let mut ids: Vec<u32> = piece.iter().map(|&byte| u32::from(byte)).collect();
            for merge in &artifact.merges {
                let mut next = Vec::with_capacity(ids.len());
                let mut index = 0;
                while index < ids.len() {
                    if index + 1 < ids.len()
                        && ids[index] == merge.left
                        && ids[index + 1] == merge.right
                    {
                        next.push(merge.id);
                        index += 2;
                    } else {
                        next.push(ids[index]);
                        index += 1;
                    }
                }
                ids = next;
            }
            output.extend(ids);
        });
        output
    }
}
