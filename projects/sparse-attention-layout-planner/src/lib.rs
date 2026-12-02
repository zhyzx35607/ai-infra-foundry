use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Pattern {
    LocalWindow { radius_blocks: usize },
    GlobalTokens { token_count: usize, radius_blocks: usize },
    ExplicitBlocks { blocks: Vec<[usize; 2]> },
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LayoutSpec {
    pub sequence_lengths: Vec<usize>,
    pub block_size: usize,
    pub pattern: Pattern,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BatchMetrics {
    pub sequence_length: usize,
    pub query_blocks: usize,
    pub allocated_tokens: usize,
    pub padding_tokens: usize,
    pub active_blocks: usize,
    pub covered_token_pairs: u128,
    pub useful_token_pairs: u128,
    pub padding_token_pairs: u128,
    pub qk_multiply_adds: u128,
    pub softmax_operations: u128,
    pub value_multiply_adds: u128,
    pub estimated_bytes: u128,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub block_size: usize,
    pub pattern: Pattern,
    pub assumptions: Vec<String>,
    pub batches: Vec<BatchMetrics>,
    pub totals: BatchMetrics,
}

impl LayoutSpec {
    pub fn local_window(sequence_lengths: Vec<usize>, block_size: usize, radius_blocks: usize) -> Self {
        Self { sequence_lengths, block_size, pattern: Pattern::LocalWindow { radius_blocks } }
    }
    pub fn global_tokens(sequence_lengths: Vec<usize>, block_size: usize, token_count: usize, radius_blocks: usize) -> Self {
        Self { sequence_lengths, block_size, pattern: Pattern::GlobalTokens { token_count, radius_blocks } }
    }
    pub fn explicit_blocks(sequence_lengths: Vec<usize>, block_size: usize, blocks: Vec<[usize; 2]>) -> Self {
        Self { sequence_lengths, block_size, pattern: Pattern::ExplicitBlocks { blocks } }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.sequence_lengths.is_empty() { return Err("sequence_lengths must not be empty".into()); }
        if self.sequence_lengths.contains(&0) { return Err("sequence lengths must be positive".into()); }
        if self.block_size == 0 { return Err("block_size must be positive".into()); }
        match &self.pattern {
            Pattern::LocalWindow { .. } => {}
            Pattern::GlobalTokens { token_count, .. } if *token_count == 0 => return Err("global token_count must be positive".into()),
            Pattern::GlobalTokens { .. } => {}
            Pattern::ExplicitBlocks { blocks } => {
                if blocks.is_empty() { return Err("explicit blocks must not be empty".into()); }
                let mut unique = BTreeSet::new();
                for &[q, k] in blocks {
                    if !unique.insert((q, k)) { return Err("explicit blocks must be unique".into()); }
                }
            }
        }
        let max_blocks = self.sequence_lengths.iter().map(|&n| div_ceil(n, self.block_size)).max().unwrap_or(0);
        if let Pattern::ExplicitBlocks { blocks } = &self.pattern {
            if blocks.iter().any(|&[q, k]| q >= max_blocks || k >= max_blocks) {
                return Err(format!("explicit block indices must be below batch maximum block count {max_blocks}"));
            }
        }
        Ok(())
    }

    pub fn analyze(&self) -> Result<Report, String> {
        self.validate()?;
        let mut batches = Vec::with_capacity(self.sequence_lengths.len());
        for &length in &self.sequence_lengths {
            let blocks = div_ceil(length, self.block_size);
            let edges = active_edges(&self.pattern, blocks, self.block_size);
            let mut covered = 0u128;
            let mut useful = 0u128;
            for &(q, k) in &edges {
                let qn = (length - q * self.block_size).min(self.block_size);
                let kn = (length - k * self.block_size).min(self.block_size);
                covered += (self.block_size as u128) * (self.block_size as u128);
                useful += (qn as u128) * (kn as u128);
            }
            let d = length as u128;
            let pairs = useful;
            batches.push(BatchMetrics {
                sequence_length: length,
                query_blocks: blocks,
                allocated_tokens: blocks * self.block_size,
                padding_tokens: blocks * self.block_size - length,
                active_blocks: edges.len(),
                covered_token_pairs: covered,
                useful_token_pairs: useful,
                padding_token_pairs: covered - useful,
                qk_multiply_adds: 2 * pairs * d,
                softmax_operations: 5 * pairs,
                value_multiply_adds: 2 * pairs * d,
                estimated_bytes: bytes_for(length, self.block_size, &edges, d, pairs),
            });
        }
        let totals = aggregate(&batches);
        Ok(Report {
            block_size: self.block_size,
            pattern: self.pattern.clone(),
            assumptions: vec![
                "A block edge activates one query-block/key-block tile; duplicates are rejected.".into(),
                "Useful token pairs clip edge tiles to each sequence length; covered pairs count full allocated block tiles.".into(),
                "QK and AV each count two scalar multiply-add operations per useful pair per head dimension.".into(),
                "Softmax proxy is five scalar operations per useful pair, excluding reductions and exponentials cost variation.".into(),
                "Traffic assumes f32 Q/K/V, one head, no cache reuse, and reads Q/K/V once per useful pair; bytes are 4*(3*L + 2*pairs).".into(),
            ],
            batches,
            totals,
        })
    }
}

fn div_ceil(n: usize, d: usize) -> usize { n / d + usize::from(!n.is_multiple_of(d)) }

fn active_edges(pattern: &Pattern, count: usize, block_size: usize) -> BTreeSet<(usize, usize)> {
    let mut edges = BTreeSet::new();
    match pattern {
        Pattern::LocalWindow { radius_blocks } => {
            for q in 0..count {
                let low = q.saturating_sub(*radius_blocks);
                let high = q.saturating_add(*radius_blocks).min(count - 1);
                for k in low..=high { edges.insert((q, k)); }
            }
        }
        Pattern::GlobalTokens { token_count, radius_blocks } => {
            let globals = div_ceil(*token_count, block_size).min(count);
            for q in 0..count {
                let low = q.saturating_sub(*radius_blocks);
                let high = q.saturating_add(*radius_blocks).min(count - 1);
                for k in low..=high { edges.insert((q, k)); }
                for g in 0..globals { edges.insert((q, g)); edges.insert((g, q)); }
            }
        }
        Pattern::ExplicitBlocks { blocks } => edges.extend(blocks.iter().filter_map(|&edge| (edge[0] < count && edge[1] < count).then_some((edge[0], edge[1])))),
    }
    edges
}

fn bytes_for(length: usize, _block_size: usize, _edges: &BTreeSet<(usize, usize)>, d: u128, pairs: u128) -> u128 {
    let _ = d;
    4 * (3 * length as u128 + 2 * pairs)
}

fn aggregate(rows: &[BatchMetrics]) -> BatchMetrics {
    let mut total = BatchMetrics { sequence_length: 0, query_blocks: 0, allocated_tokens: 0, padding_tokens: 0, active_blocks: 0, covered_token_pairs: 0, useful_token_pairs: 0, padding_token_pairs: 0, qk_multiply_adds: 0, softmax_operations: 0, value_multiply_adds: 0, estimated_bytes: 0 };
    for row in rows {
        total.sequence_length += row.sequence_length;
        total.query_blocks += row.query_blocks;
        total.allocated_tokens += row.allocated_tokens;
        total.padding_tokens += row.padding_tokens;
        total.active_blocks += row.active_blocks;
        total.covered_token_pairs += row.covered_token_pairs;
        total.useful_token_pairs += row.useful_token_pairs;
        total.padding_token_pairs += row.padding_token_pairs;
        total.qk_multiply_adds += row.qk_multiply_adds;
        total.softmax_operations += row.softmax_operations;
        total.value_multiply_adds += row.value_multiply_adds;
        total.estimated_bytes += row.estimated_bytes;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_ragged_local_and_explicit_costs() {
        let local = LayoutSpec::local_window(vec![5], 4, 0).analyze().unwrap();
        let row = &local.batches[0];
        assert_eq!((row.query_blocks, row.padding_tokens, row.active_blocks), (2, 3, 2));
        assert_eq!((row.covered_token_pairs, row.useful_token_pairs, row.padding_token_pairs), (32, 17, 15));
        assert_eq!((row.qk_multiply_adds, row.softmax_operations, row.value_multiply_adds, row.estimated_bytes), (170, 85, 170, 196));
        let explicit = LayoutSpec::explicit_blocks(vec![3], 2, vec![[0, 1], [1, 0]]).analyze().unwrap();
        assert_eq!(explicit.totals.useful_token_pairs, 4);
        assert_eq!(explicit.totals.estimated_bytes, 68);
    }

    #[test]
    fn seeded_sweep_is_repeatable_and_larger_blocks_do_not_reduce_tile_work() {
        let lengths = seeded_lengths(42, 12);
        let reports: Vec<_> = [2, 4, 8].iter().map(|&b| LayoutSpec::local_window(lengths.clone(), b, 1).analyze().unwrap()).collect();
        assert_eq!(reports, [2, 4, 8].iter().map(|&b| LayoutSpec::local_window(seeded_lengths(42, 12), b, 1).analyze().unwrap()).collect::<Vec<_>>());
        assert!(reports.windows(2).all(|w| w[1].totals.covered_token_pairs >= w[0].totals.covered_token_pairs));
        assert!(reports.windows(2).all(|w| w[1].totals.active_blocks <= w[0].totals.active_blocks));
    }

    fn seeded_lengths(seed: u64, n: usize) -> Vec<usize> {
        let mut state = seed;
        (0..n).map(|_| { state ^= state << 13; state ^= state >> 7; state ^= state << 17; 1 + (state as usize % 97) }).collect()
    }
}
