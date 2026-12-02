use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_BATCH: u64 = 4096;
pub const MAX_SEQUENCE: u64 = 1_000_000;
pub const MAX_HEADS: u64 = 1024;
pub const MAX_HEAD_DIM: u64 = 4096;
pub const MAX_BYTES_PER_ELEMENT: u64 = 16;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub batch: u64,
    pub sequence: u64,
    pub query_heads: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    #[serde(default = "two")]
    pub element_bytes: u64,
    #[serde(default = "two")]
    pub kv_element_bytes: u64,
    #[serde(default)]
    pub tile_q: u64,
    #[serde(default)]
    pub tile_k: u64,
    #[serde(default)]
    pub memory_budget_bytes: Option<u64>,
}
fn two() -> u64 { 2 }
impl Workload {
    pub fn validate(&self) -> Result<(), EstimateError> {
        if self.batch == 0 || self.batch > MAX_BATCH || self.sequence == 0 || self.sequence > MAX_SEQUENCE
            || self.query_heads == 0 || self.query_heads > MAX_HEADS || self.kv_heads == 0 || self.kv_heads > self.query_heads
            || !self.query_heads.is_multiple_of(self.kv_heads) || self.head_dim == 0 || self.head_dim > MAX_HEAD_DIM
            || self.element_bytes == 0 || self.element_bytes > MAX_BYTES_PER_ELEMENT
            || self.kv_element_bytes == 0 || self.kv_element_bytes > MAX_BYTES_PER_ELEMENT {
            return Err(EstimateError("workload dimensions or element widths outside supported bounds; kv_heads must divide query_heads".into()));
        }
        if (self.tile_q == 0) != (self.tile_k == 0) || self.tile_q > self.sequence || self.tile_k > self.sequence {
            return Err(EstimateError("tile_q and tile_k must both be zero (untiled) or in 1..=sequence".into()));
        }
        Ok(())
    }
}
#[derive(Debug)] pub struct EstimateError(pub String);
impl fmt::Display for EstimateError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for EstimateError {}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub report_version: u32,
    pub workload: Workload,
    pub attention_flops: u64,
    pub qkv_activation_bytes: u64,
    pub score_intermediate_bytes: u64,
    pub kv_cache_bytes: u64,
    pub lower_bound_traffic_bytes: u64,
    pub tiled_traffic_bytes: Option<u64>,
    pub feasible: bool,
    pub diagnostics: Vec<String>,
    pub assumptions: Vec<&'static str>,
}
fn mul(vals: &[u64]) -> Result<u64, EstimateError> { vals.iter().try_fold(1u64, |a, &b| a.checked_mul(b).ok_or_else(|| EstimateError("arithmetic overflow".into()))) }
pub fn estimate(w: &Workload) -> Result<Report, EstimateError> {
    w.validate()?;
    let b=w.batch; let s=w.sequence; let h=w.query_heads; let kh=w.kv_heads; let d=w.head_dim;
    let flops=mul(&[4,b,h,s,s,d])?;
    let qkv=mul(&[b,s,(h+2*kh),d,w.element_bytes])?;
    let score=mul(&[b,h,s,s,w.element_bytes])?;
    let kv=mul(&[2,b,s,kh,d,w.kv_element_bytes])?;
    // One read of Q/K/V and one write of output; score matrix is not materialized by fused attention.
    let output=mul(&[b,s,h,d,w.element_bytes])?;
    let traffic=qkv.checked_add(output).ok_or_else(|| EstimateError("arithmetic overflow".into()))?;
    let tiled=if w.tile_q == 0 { None } else {
        // Tiled K/V are reloaded once per query tile; Q and output are streamed once.
        let qout=mul(&[b,s,h,d,2,w.element_bytes])?;
        let kvreads=mul(&[2,b,s,kh,d,w.kv_element_bytes, s.div_ceil(w.tile_q)])?;
        Some(qout.checked_add(kvreads).ok_or_else(|| EstimateError("arithmetic overflow".into()))?)
    };
    let mut diagnostics=Vec::new();
    if let Some(limit)=w.memory_budget_bytes { if kv.checked_add(qkv).and_then(|v|v.checked_add(score)).is_none_or(|v| v>limit) { diagnostics.push(format!("estimated resident bytes exceed memory budget {limit}")); } }
    let feasible=diagnostics.is_empty();
    Ok(Report { report_version:1, workload:w.clone(), attention_flops:flops, qkv_activation_bytes:qkv, score_intermediate_bytes:score, kv_cache_bytes:kv, lower_bound_traffic_bytes:traffic, tiled_traffic_bytes:tiled, feasible, diagnostics, assumptions:vec!["FLOPs count multiply and add separately for QK^T and PV; causal masking is not modeled.","QKV activation bytes include Q, K, and V tensors; score intermediate is the full dense score matrix.","Lower-bound traffic reads Q/K/V once and writes output once; tiled traffic accounts for repeated K/V loads per query tile.","Memory budget checks QKV activations, score intermediate, and KV cache as concurrently resident."] })
}
