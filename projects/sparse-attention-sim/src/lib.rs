#![allow(clippy::cast_precision_loss, clippy::missing_errors_doc)]

use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_SEQUENCE: u32 = 1_000_000;
pub const MAX_HEAD_DIM: u32 = 16_384;
pub const MAX_BLOCKS: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimError {
    Invalid(&'static str),
    Overflow,
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::Invalid(s) => write!(f, "invalid input: {s}"), Self::Overflow => write!(f, "estimate overflow") }
    }
}
impl std::error::Error for SimError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutInput { pub sequence: u32, pub block: u32, pub blocks: Vec<[u32; 2]> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layout { sequence: u32, block: u32, grid: u32, blocks: Vec<[u32; 2]> }
#[derive(Debug, Clone, Serialize)]
pub struct SparsityStats { pub grid_blocks: u64, pub active_blocks: u64, pub density: f64, pub active_fraction: f64 }
impl Layout {
    pub fn new(input: LayoutInput) -> Result<Self, SimError> {
        if input.sequence == 0 || input.sequence > MAX_SEQUENCE { return Err(SimError::Invalid("sequence must be in 1..=1,000,000")); }
        if input.block == 0 || input.block > MAX_SEQUENCE { return Err(SimError::Invalid("block must be in 1..=1,000,000")); }
        let grid = input.sequence.div_ceil(input.block);
        let grid_count = u64::from(grid).checked_mul(u64::from(grid)).ok_or(SimError::Overflow)?;
        if input.blocks.len() > MAX_BLOCKS || input.blocks.len() as u64 > grid_count { return Err(SimError::Invalid("too many blocks")); }
        let mut blocks = input.blocks;
        blocks.sort_unstable();
        if blocks.windows(2).any(|w| w[0] == w[1]) { return Err(SimError::Invalid("duplicate block coordinate")); }
        if blocks.iter().any(|[row, col]| *row >= grid || *col >= grid) { return Err(SimError::Invalid("block coordinate outside grid")); }
        Ok(Self { sequence: input.sequence, block: input.block, grid, blocks })
    }
    #[must_use]
    pub fn stats(&self) -> SparsityStats {
        let count = u64::from(self.grid) * u64::from(self.grid);
        let active = self.blocks.len() as u64;
        SparsityStats { grid_blocks: count, active_blocks: active, density: if count == 0 { 0.0 } else { active as f64 / count as f64 }, active_fraction: if count == 0 { 0.0 } else { 1.0 - active as f64 / count as f64 } }
    }
    #[must_use]
    pub fn sequence(&self) -> u32 { self.sequence }
    #[must_use]
    pub fn block(&self) -> u32 { self.block }
    #[must_use]
    pub fn grid(&self) -> u32 { self.grid }
    #[must_use]
    pub fn active_blocks(&self) -> &[[u32; 2]] { &self.blocks }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload { pub sequence: u32, pub head_dim: u32, pub batch: u32, pub heads: u32, pub bytes_per_element: u32 }
impl Workload {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.sequence == 0 || self.sequence > MAX_SEQUENCE { return Err(SimError::Invalid("sequence must be in 1..=1,000,000")); }
        if self.head_dim == 0 || self.head_dim > MAX_HEAD_DIM { return Err(SimError::Invalid("head_dim must be in 1..=16,384")); }
        if self.batch == 0 || self.heads == 0 || !matches!(self.bytes_per_element, 1 | 2 | 4 | 8) { return Err(SimError::Invalid("batch, heads, and supported element size must be positive")); }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model { pub compute_flops_per_second: f64, pub memory_bytes_per_second: f64, pub launch_microseconds: f64, pub mask_ops_per_block: u64, pub latency_weight: f64, pub memory_weight: f64, pub max_temporary_bytes: Option<u64> }
impl Model {
    fn validate(&self) -> Result<(), SimError> {
        if !self.compute_flops_per_second.is_finite() || self.compute_flops_per_second <= 0.0 || !self.memory_bytes_per_second.is_finite() || self.memory_bytes_per_second <= 0.0 || !self.launch_microseconds.is_finite() || self.launch_microseconds < 0.0 || !self.latency_weight.is_finite() || self.latency_weight < 0.0 || !self.memory_weight.is_finite() || self.memory_weight < 0.0 || self.latency_weight + self.memory_weight == 0.0 { return Err(SimError::Invalid("model rates and weights must be finite and nonnegative, with positive rates and total weight")); }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Estimate { pub block: u32, pub dense_flops: u64, pub useful_flops: u64, pub executed_flops: u64, pub masking_ops: u64, pub qk_bytes: u64, pub value_bytes: u64, pub intermediate_bytes: u64, pub temporary_bytes: u64, pub latency_seconds: f64, pub score: f64 }
#[derive(Debug, Clone, Serialize)]
pub struct Rejected { pub block: u32, pub reason: String }
#[derive(Debug, Clone, Serialize)]
pub struct Plan { pub assumptions: Vec<&'static str>, pub ranking: Vec<Estimate>, pub rejected: Vec<Rejected> }

fn mul(values: &[u64]) -> Result<u64, SimError> { values.iter().try_fold(1_u64, |acc, x| acc.checked_mul(*x).ok_or(SimError::Overflow)) }
fn ceil(value: u32, tile: u32) -> u64 { u64::from(value.div_ceil(tile)) }
pub fn estimate(work: &Workload, layout: &Layout, model: &Model) -> Result<Estimate, SimError> {
    work.validate()?; model.validate()?;
    if work.sequence != layout.sequence { return Err(SimError::Invalid("workload and layout sequence differ")); }
    let s = u64::from(work.sequence); let d = u64::from(work.head_dim); let b = u64::from(work.batch); let h = u64::from(work.heads); let elem = u64::from(work.bytes_per_element); let tile = u64::from(layout.block());
    let scale = mul(&[2, b, h, d])?;
    let dense_flops = mul(&[scale, s, s])?;
    let active = layout.active_blocks().len() as u64;
    let padded_seq = mul(&[ceil(work.sequence, layout.block()), tile])?;
    let useful_flops = mul(&[scale, s, s, active])?.checked_div(u64::from(layout.grid()).pow(2)).ok_or(SimError::Overflow)?;
    let executed_flops = mul(&[scale, active, tile, tile])?;
    let masking_ops = mul(&[active, model.mask_ops_per_block, b, h])?;
    let qk_bytes = mul(&[b, h, padded_seq, d, elem])?;
    let value_bytes = qk_bytes;
    let intermediate_bytes = mul(&[b, h, active, tile, tile, elem])?;
    let output_bytes = mul(&[b, h, s, d, elem])?;
    let temporary_bytes = intermediate_bytes.checked_add(output_bytes).ok_or(SimError::Overflow)?;
    let compute_s = executed_flops as f64 / model.compute_flops_per_second;
    let memory_s = qk_bytes.saturating_add(value_bytes).saturating_add(temporary_bytes) as f64 / model.memory_bytes_per_second;
    let latency_seconds = model.launch_microseconds / 1_000_000.0 + compute_s + memory_s;
    let score = latency_seconds * model.latency_weight + temporary_bytes as f64 * model.memory_weight;
    Ok(Estimate { block: layout.block(), dense_flops, useful_flops, executed_flops, masking_ops, qk_bytes, value_bytes, intermediate_bytes, temporary_bytes, latency_seconds, score })
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest { pub workload: Workload, pub blocks: Vec<[u32; 2]>, pub candidates: Vec<u32>, pub model: Model }
impl PlanRequest {
    pub fn run(self) -> Result<Plan, SimError> {
        self.workload.validate()?;
        if self.candidates.is_empty() || self.candidates.len() > 256 { return Err(SimError::Invalid("candidate count must be in 1..=256")); }
        let mut ranking = Vec::new(); let mut rejected = Vec::new();
        for block in self.candidates {
            let attempt = Layout::new(LayoutInput { sequence: self.workload.sequence, block, blocks: self.blocks.clone() }).and_then(|layout| estimate(&self.workload, &layout, &self.model));
            match attempt {
                Ok(result) if self.model.max_temporary_bytes.is_some_and(|limit| result.temporary_bytes > limit) => rejected.push(Rejected { block, reason: format!("temporary storage {} exceeds limit {}", result.temporary_bytes, self.model.max_temporary_bytes.unwrap_or_default()) }),
                Ok(result) => ranking.push(result),
                Err(error) => rejected.push(Rejected { block, reason: error.to_string() }),
            }
        }
        ranking.sort_by(|a, b| a.score.total_cmp(&b.score).then(a.block.cmp(&b.block)));
        rejected.sort_by_key(|item| item.block);
        Ok(Plan { assumptions: vec!["FLOPs count multiply-add as two operations", "active blocks are full block tiles and may include padded sequence elements", "Q/K and V traffic are one read per padded sequence position", "temporary storage includes per-active-block score tiles and the output tensor", "latency is launch overhead plus compute and modeled memory time; no overlap is assumed"], ranking, rejected })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn model() -> Model { Model { compute_flops_per_second: 1e12, memory_bytes_per_second: 1e12, launch_microseconds: 0.0, mask_ops_per_block: 4, latency_weight: 1.0, memory_weight: 0.0, max_temporary_bytes: None } }
    #[test]
    fn hand_computed_dense_and_sparse_costs_and_repeatable_order() {
        let workload = Workload { sequence: 4, head_dim: 2, batch: 1, heads: 1, bytes_per_element: 2 };
        let dense = Layout::new(LayoutInput { sequence: 4, block: 2, blocks: vec![[0,0],[0,1],[1,0],[1,1]] }).unwrap();
        let dense_estimate = estimate(&workload, &dense, &model()).unwrap();
        assert_eq!((dense_estimate.dense_flops, dense_estimate.useful_flops, dense_estimate.executed_flops), (64, 64, 64));
        assert_eq!((dense_estimate.qk_bytes, dense_estimate.value_bytes, dense_estimate.intermediate_bytes, dense_estimate.temporary_bytes), (16,16,32,48));
        let sparse = Layout::new(LayoutInput { sequence: 4, block: 2, blocks: vec![[0,0],[1,1]] }).unwrap();
        let sparse_estimate = estimate(&workload, &sparse, &model()).unwrap();
        assert_eq!((sparse_estimate.useful_flops, sparse_estimate.executed_flops, sparse_estimate.masking_ops), (32,32,8));
        let request = || PlanRequest { workload: workload.clone(), blocks: vec![[0,0],[1,1]], candidates: vec![2,1,2], model: model() }.run().unwrap();
        let first_ranking = serde_json::to_string(&request().ranking).unwrap();
        let repeated_ranking = serde_json::to_string(&request().ranking).unwrap();
        assert_eq!(first_ranking, repeated_ranking);
    }
    #[test]
    fn rejects_duplicate_and_out_of_grid_coordinates() {
        assert!(Layout::new(LayoutInput { sequence: 8, block: 4, blocks: vec![[0,0],[0,0]] }).is_err());
        assert!(Layout::new(LayoutInput { sequence: 8, block: 4, blocks: vec![[2,0]] }).is_err());
    }
}
