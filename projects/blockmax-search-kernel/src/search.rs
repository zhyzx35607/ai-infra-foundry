use crate::index::{tokenize, Posting, PostingBlock, Segment, TermPostings};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Hit {
    pub doc_id: u32,
    pub score: f64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct SearchStats {
    pub decoded_postings: u64,
    pub fully_scored_documents: u64,
    pub postings_skipped: u64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub stats: SearchStats,
}

struct Cursor<'a> {
    postings: &'a [Posting],
    blocks: &'a [PostingBlock],
    position: usize,
    block_index: usize,
    idf: f64,
}

impl Cursor<'_> {
    fn current_doc(&self) -> Option<u32> {
        self.postings
            .get(self.position)
            .map(|posting| posting.doc_id)
    }

    fn current_block(&self) -> Option<&PostingBlock> {
        self.blocks.get(self.block_index)
    }

    fn current_block_end_doc(&self) -> Option<u32> {
        let block = self.current_block()?;
        let end = (block.start as usize).checked_add(block.len as usize)?;
        if block.len == 0 || end > self.postings.len() {
            return None;
        }
        self.postings.get(end - 1).map(|posting| posting.doc_id)
    }

    fn block_upper_bound(&self, segment: &Segment) -> f64 {
        let Some(block) = self.current_block() else {
            return f64::INFINITY;
        };
        let score = bm25_score(
            self.idf,
            block.max_tf,
            block.min_doc_len,
            segment.average_document_length,
        );
        inflate_bound(score)
    }

    fn sync_block(&mut self) {
        while let Some(block) = self.blocks.get(self.block_index) {
            let Some(end) = (block.start as usize).checked_add(block.len as usize) else {
                return;
            };
            if self.position < end {
                break;
            }
            self.block_index += 1;
        }
    }

    fn advance_to(&mut self, target: u32) -> usize {
        let skipped =
            self.postings[self.position..].partition_point(|posting| posting.doc_id < target);
        self.position += skipped;
        self.sync_block();
        skipped
    }

    fn advance_one(&mut self) {
        self.position += 1;
        self.sync_block();
    }
}

/// Execute a block-max WAND traversal over immutable posting blocks.
///
/// Each iteration searches only through the earliest active block boundary. A
/// block's BM25 upper bound uses its maximum term frequency and minimum
/// document length. WAND pivot selection skips postings that cannot reach the
/// current top-k threshold, while block boundaries keep future blocks out of
/// the active bound until their cursors reach them.
pub fn search(segment: &Segment, query: &str, top_k: usize) -> SearchResult {
    let query_terms: BTreeSet<String> = tokenize(query).into_iter().collect();
    let mut cursors = Vec::new();
    let document_count = segment.documents.len();

    for term in query_terms {
        let Some(term_postings) = segment.terms.get(&term) else {
            continue;
        };
        if term_postings.postings.is_empty() {
            continue;
        }
        if !term_blocks_are_safe(segment, term_postings) {
            return exhaustive_search(segment, query, top_k);
        }
        let idf = inverse_document_frequency(document_count, term_postings.postings.len());
        cursors.push(Cursor {
            postings: &term_postings.postings,
            blocks: &term_postings.blocks,
            position: 0,
            block_index: 0,
            idf,
        });
    }

    if top_k == 0 {
        let skipped = cursors
            .iter()
            .map(|cursor| cursor.postings.len() as u64)
            .sum();
        return SearchResult {
            hits: Vec::new(),
            stats: SearchStats {
                postings_skipped: skipped,
                ..SearchStats::default()
            },
        };
    }

    let mut result = SearchResult::default();
    while cursors.iter().any(|cursor| cursor.current_doc().is_some()) {
        let Some(boundary) = earliest_block_boundary(&mut cursors) else {
            return exhaustive_search(segment, query, top_k);
        };

        let mut ordered: Vec<usize> = cursors
            .iter()
            .enumerate()
            .filter_map(|(index, cursor)| {
                cursor
                    .current_doc()
                    .filter(|doc_id| *doc_id <= boundary)
                    .map(|_| index)
            })
            .collect();
        ordered.sort_unstable_by_key(|index| (cursors[*index].current_doc(), *index));

        if ordered.is_empty() {
            return exhaustive_search(segment, query, top_k);
        }

        let threshold = threshold_score(&result.hits, top_k);
        let mut cumulative_bound = 0.0;
        let mut pivot = None;
        for &cursor_index in &ordered {
            let term_bound = cursors[cursor_index].block_upper_bound(segment);
            cumulative_bound = add_upper_bounds(cumulative_bound, term_bound);
            if cumulative_bound >= threshold {
                pivot = cursors[cursor_index].current_doc();
                break;
            }
        }

        let Some(pivot_doc) = pivot else {
            for cursor in &mut cursors {
                if cursor
                    .current_doc()
                    .is_some_and(|doc_id| doc_id <= boundary)
                {
                    result.stats.postings_skipped += cursor.advance_through(boundary) as u64;
                }
            }
            continue;
        };

        if cursors[ordered[0]].current_doc() == Some(pivot_doc) {
            let mut score = 0.0;
            let mut matched_cursors = Vec::new();
            let document_length = segment.document_length(pivot_doc).unwrap_or_default();

            for (index, cursor) in cursors.iter().enumerate() {
                if cursor.current_doc() == Some(pivot_doc) {
                    let posting = &cursor.postings[cursor.position];
                    score += bm25_score(
                        cursor.idf,
                        posting.term_frequency,
                        document_length,
                        segment.average_document_length,
                    );
                    matched_cursors.push(index);
                }
            }

            result.stats.decoded_postings += matched_cursors.len() as u64;
            result.stats.fully_scored_documents += 1;
            retain_hit(
                &mut result.hits,
                Hit {
                    doc_id: pivot_doc,
                    score,
                },
                top_k,
            );
            for index in matched_cursors {
                cursors[index].advance_one();
            }
        } else {
            let advances: Vec<usize> = ordered
                .iter()
                .take_while(|&&index| {
                    cursors[index]
                        .current_doc()
                        .is_some_and(|doc_id| doc_id < pivot_doc)
                })
                .copied()
                .collect();
            for cursor_index in advances {
                result.stats.postings_skipped += cursors[cursor_index].advance_to(pivot_doc) as u64;
            }
        }
    }

    result
}

impl Cursor<'_> {
    fn advance_through(&mut self, boundary: u32) -> usize {
        let skipped =
            self.postings[self.position..].partition_point(|posting| posting.doc_id <= boundary);
        self.position += skipped;
        self.sync_block();
        skipped
    }
}

/// Exhaustively score every posting for the distinct query terms.
pub fn exhaustive_search(segment: &Segment, query: &str, top_k: usize) -> SearchResult {
    if top_k == 0 {
        return SearchResult::default();
    }

    let query_terms: BTreeSet<String> = tokenize(query).into_iter().collect();
    let mut scores = BTreeMap::<u32, f64>::new();
    let mut decoded_postings = 0_u64;

    for term in &query_terms {
        let Some(term_postings) = segment.terms.get(term) else {
            continue;
        };
        let idf = inverse_document_frequency(segment.documents.len(), term_postings.postings.len());
        for posting in &term_postings.postings {
            let doc_len = segment.document_length(posting.doc_id).unwrap_or_default();
            let contribution = bm25_score(
                idf,
                posting.term_frequency,
                doc_len,
                segment.average_document_length,
            );
            *scores.entry(posting.doc_id).or_default() += contribution;
            decoded_postings += 1;
        }
    }

    let fully_scored_documents = scores.len() as u64;
    let mut hits = Vec::with_capacity(scores.len().min(top_k));
    for (doc_id, score) in scores {
        retain_hit(&mut hits, Hit { doc_id, score }, top_k);
    }

    SearchResult {
        stats: SearchStats {
            decoded_postings,
            fully_scored_documents,
            postings_skipped: 0,
        },
        hits,
    }
}

fn earliest_block_boundary(cursors: &mut [Cursor<'_>]) -> Option<u32> {
    let mut boundary = None;
    for cursor in cursors {
        if cursor.current_doc().is_none() {
            continue;
        }
        cursor.sync_block();
        let end_doc = cursor.current_block_end_doc()?;
        boundary = Some(boundary.map_or(end_doc, |current: u32| current.min(end_doc)));
    }
    boundary
}

fn term_blocks_are_safe(segment: &Segment, term: &TermPostings) -> bool {
    if term.postings.is_empty() {
        return term.blocks.is_empty();
    }

    let mut expected_start = 0_usize;
    let mut previous_doc = None;
    for block in &term.blocks {
        if block.start as usize != expected_start || block.len == 0 {
            return false;
        }
        let Some(end) = expected_start.checked_add(block.len as usize) else {
            return false;
        };
        if end > term.postings.len() {
            return false;
        }

        let block_postings = &term.postings[expected_start..end];
        let mut actual_max_tf = 0_u32;
        let mut actual_min_len = u32::MAX;
        for posting in block_postings {
            if posting.term_frequency == 0
                || previous_doc.is_some_and(|previous| previous >= posting.doc_id)
            {
                return false;
            }
            let Some(doc_len) = segment.document_length(posting.doc_id) else {
                return false;
            };
            actual_max_tf = actual_max_tf.max(posting.term_frequency);
            actual_min_len = actual_min_len.min(doc_len);
            previous_doc = Some(posting.doc_id);
        }
        if block.max_tf < actual_max_tf || block.min_doc_len > actual_min_len {
            return false;
        }
        expected_start = end;
    }
    expected_start == term.postings.len()
}

fn inverse_document_frequency(document_count: usize, document_frequency: usize) -> f64 {
    if document_count == 0 || document_frequency == 0 {
        return 0.0;
    }
    let count = document_count as f64;
    let frequency = document_frequency.min(document_count) as f64;
    (1.0 + (count - frequency + 0.5) / (frequency + 0.5)).ln()
}

fn bm25_score(idf: f64, term_frequency: u32, document_length: u32, average_length: f64) -> f64 {
    if term_frequency == 0 || !average_length.is_finite() || average_length <= 0.0 {
        return 0.0;
    }
    let frequency = term_frequency as f64;
    let length_norm =
        BM25_K1 * (1.0 - BM25_B + BM25_B * f64::from(document_length) / average_length);
    idf * frequency * (BM25_K1 + 1.0) / (frequency + length_norm)
}

fn inflate_bound(score: f64) -> f64 {
    if score.is_finite() {
        score + score.abs() * 1.0e-12 + f64::MIN_POSITIVE
    } else {
        f64::INFINITY
    }
}

fn add_upper_bounds(left: f64, right: f64) -> f64 {
    inflate_bound(left + right)
}

fn threshold_score(hits: &[Hit], top_k: usize) -> f64 {
    if hits.len() < top_k {
        0.0
    } else {
        hits.last().map_or(0.0, |hit| hit.score)
    }
}

fn retain_hit(hits: &mut Vec<Hit>, candidate: Hit, top_k: usize) {
    let position = hits
        .binary_search_by(|existing| compare_rank(existing, &candidate))
        .unwrap_or_else(|position| position);
    hits.insert(position, candidate);
    if hits.len() > top_k {
        hits.pop();
    }
}

fn compare_rank(left: &Hit, right: &Hit) -> std::cmp::Ordering {
    right
        .score
        .total_cmp(&left.score)
        .then_with(|| left.doc_id.cmp(&right.doc_id))
}

#[cfg(test)]
mod tests {
    use super::{exhaustive_search, search};
    use crate::index::{DocumentInput, Segment};

    #[test]
    fn block_max_results_match_exhaustive_with_stable_ties() {
        let documents = vec![
            DocumentInput {
                id: 9,
                text: "common alpha alpha".to_owned(),
            },
            DocumentInput {
                id: 2,
                text: "common alpha alpha".to_owned(),
            },
            DocumentInput {
                id: 5,
                text: "common beta".to_owned(),
            },
            DocumentInput {
                id: 20,
                text: "beta gamma".to_owned(),
            },
        ];
        let segment = Segment::build(&documents).expect("build segment");
        let actual = search(&segment, "alpha beta common", 3);
        let expected = exhaustive_search(&segment, "alpha beta common", 3);

        assert_eq!(actual.hits, expected.hits);
        assert_eq!(actual.hits[0].doc_id, 2);
        assert_eq!(actual.hits[1].doc_id, 9);
    }

    #[test]
    fn block_bounds_skip_postings_after_top_k_is_filled() {
        let mut documents = Vec::new();
        for id in 0..400 {
            let text = if id < 8 {
                format!("needle needle rare{id}")
            } else {
                format!("needle filler{}", id % 11)
            };
            documents.push(DocumentInput { id, text });
        }
        let segment = Segment::build(&documents).expect("build segment");
        let actual = search(&segment, "needle rare0", 3);
        let expected = exhaustive_search(&segment, "needle rare0", 3);

        assert_eq!(actual.hits, expected.hits);
        assert!(actual.stats.postings_skipped > 0);
        assert!(actual.stats.decoded_postings < expected.stats.decoded_postings);
    }

    #[test]
    fn multi_term_block_pruning_matches_exhaustive_with_varied_lengths() {
        let mut documents = Vec::new();
        for id in 0..512 {
            let text = if id < 12 {
                "alpha alpha alpha alpha beta beta beta beta".to_owned()
            } else {
                let filler_count = id % 9;
                format!("alpha beta {}", "filler ".repeat(filler_count))
            };
            documents.push(DocumentInput {
                id: u32::try_from(id).expect("test document ID fits u32"),
                text,
            });
        }

        let segment = Segment::build(&documents).expect("build segment");
        let actual = search(&segment, "alpha beta", 5);
        let expected = exhaustive_search(&segment, "alpha beta", 5);

        assert_eq!(actual.hits, expected.hits);
        assert_eq!(actual.hits[0].doc_id, 0);
        assert!(actual.stats.postings_skipped > 0);
        assert!(actual.stats.decoded_postings < expected.stats.decoded_postings);
    }
}
