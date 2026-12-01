use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Layout { Coo, Csr }

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation { Spmv, Spmm }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub id: String,
    pub operation: Operation,
    pub layout: Layout,
    pub rows: u64,
    pub columns: u64,
    #[serde(default)]
    pub output_columns: u64,
    pub nnz: u64,
    pub value_bytes: u8,
    pub index_bytes: u8,
    #[serde(default)]
    pub row_length_cv: f64,
    #[serde(default)]
    pub sorted_indices: bool,
    pub hardware: Hardware,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    pub memory_bandwidth_bytes_per_s: u64,
    pub compute_flops_per_s: u64,
    pub launch_latency_ns: u64,
    pub max_allocation_bytes: u64,
    #[serde(default = "default_warp")]
    pub warp_width: u32,
}
fn default_warp() -> u32 { 32 }

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy { RowWise, CooAtomic, MergeBased }

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    pub strategy: Strategy,
    pub memory_bytes: u64,
    pub index_bytes: u64,
    pub useful_flops: u64,
    pub launch_ns: u64,
    pub estimated_ns: Option<u64>,
    pub feasible: bool,
    pub limiting_factor: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub workload_id: String,
    pub selected: Option<Strategy>,
    pub candidates: Vec<Candidate>,
    pub assumptions: Vec<String>,
    pub confidence: String,
    pub rationale: String,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() { return Err("id must not be empty".into()); }
        if self.rows == 0 || self.columns == 0 { return Err("rows and columns must be positive".into()); }
        if self.operation == Operation::Spmm && self.output_columns == 0 { return Err("output_columns must be positive for spmm".into()); }
        if !matches!(self.value_bytes, 2 | 4 | 8) { return Err("value_bytes must be 2, 4, or 8".into()); }
        if !matches!(self.index_bytes, 4 | 8) { return Err("index_bytes must be 4 or 8".into()); }
        if !self.row_length_cv.is_finite() || self.row_length_cv < 0.0 { return Err("row_length_cv must be finite and nonnegative".into()); }
        if self.layout == Layout::Csr && self.nnz > 0 && self.rows == 0 { return Err("CSR requires positive rows".into()); }
        let capacity = self.rows.checked_mul(self.columns).ok_or("shape capacity overflow")?;
        if self.nnz > capacity { return Err("nnz exceeds matrix capacity".into()); }
        if self.hardware.memory_bandwidth_bytes_per_s == 0 || self.hardware.compute_flops_per_s == 0 { return Err("hardware bandwidth and compute throughput must be positive".into()); }
        if self.hardware.max_allocation_bytes == 0 || self.hardware.warp_width == 0 { return Err("hardware allocation limit and warp width must be positive".into()); }
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        self.validate()?;
        let factor = if self.operation == Operation::Spmm { self.output_columns } else { 1 };
        let output_count = self.rows.checked_mul(factor).ok_or("output size overflow")?;
        let value_bytes = self.value_bytes as u64;
        let idx = self.index_bytes as u64;
        let coo_index = self.nnz.checked_mul(2 * idx).ok_or("COO index estimate overflow")?;
        let csr_index = self.nnz.checked_mul(idx).and_then(|v| v.checked_add((self.rows + 1).checked_mul(idx)?)).ok_or("CSR index estimate overflow")?;
        let index_bytes = if self.layout == Layout::Coo { coo_index } else { csr_index };
        let values = self.nnz.checked_mul(value_bytes).ok_or("value estimate overflow")?;
        let dense_rhs = self.columns.checked_mul(factor).and_then(|v| v.checked_mul(value_bytes)).ok_or("input estimate overflow")?;
        let output_bytes = output_count.checked_mul(value_bytes).ok_or("output estimate overflow")?;
        let memory_bytes = index_bytes.checked_add(values).and_then(|v| v.checked_add(dense_rhs)).and_then(|v| v.checked_add(output_bytes)).ok_or("memory estimate overflow")?;
        let useful_flops = self.nnz.checked_mul(2).and_then(|v| v.checked_mul(factor)).ok_or("flop estimate overflow")?;
        let launch = self.hardware.launch_latency_ns;
        let density = self.nnz as f64 / (self.rows as f64 * self.columns as f64);
        let skew_penalty = 1.0 + self.row_length_cv.min(8.0) * 0.08;
        let mut candidates = Vec::new();
        let strategies = match self.layout { Layout::Coo => [Strategy::CooAtomic, Strategy::MergeBased, Strategy::RowWise], Layout::Csr => [Strategy::RowWise, Strategy::MergeBased, Strategy::CooAtomic] };
        for strategy in strategies {
            let supported = match strategy { Strategy::CooAtomic => self.layout == Layout::Coo, Strategy::RowWise => self.layout == Layout::Csr, Strategy::MergeBased => true };
            let allocation = memory_bytes <= self.hardware.max_allocation_bytes;
            let feasible = supported && allocation;
            let limiting_factor = if !supported { "layout incompatible".to_string() } else if !allocation { format!("estimated allocation {memory_bytes} exceeds limit {}", self.hardware.max_allocation_bytes) } else { "none".into() };
            let strategy_factor = match strategy {
                Strategy::RowWise => skew_penalty,
                Strategy::CooAtomic => 1.12 + density * 0.20,
                Strategy::MergeBased => 1.08 + self.row_length_cv.min(8.0) * 0.015,
            };
            let extra = if strategy == Strategy::MergeBased { (launch as f64 * 0.35) as u64 } else { 0 };
            let traffic_ns = (memory_bytes as f64 / self.hardware.memory_bandwidth_bytes_per_s as f64 * 1e9 * strategy_factor).ceil();
            let arithmetic_ns = (useful_flops as f64 / self.hardware.compute_flops_per_s as f64 * 1e9).ceil();
            let estimate = (traffic_ns + arithmetic_ns + launch as f64 + extra as f64).min(u64::MAX as f64) as u64;
            candidates.push(Candidate { strategy, memory_bytes, index_bytes, useful_flops, launch_ns: launch + extra, estimated_ns: feasible.then_some(estimate), feasible, limiting_factor });
        }
        let selected = candidates.iter().filter(|candidate| candidate.feasible).min_by_key(|candidate| candidate.estimated_ns).map(|candidate| candidate.strategy);
        let rationale = match selected {
            Some(strategy) => format!("selected {strategy:?} with the lowest estimated latency among feasible candidates; density={density:.6}, row_length_cv={:.3}", self.row_length_cv),
            None => "no candidate is feasible under the hardware allocation limit and layout constraints".into(),
        };
        let confidence = if self.row_length_cv > 2.0 || density > 0.5 || self.nnz == 0 { "low" } else { "medium" }.to_string();
        Ok(Plan { workload_id: self.id.clone(), selected, candidates, assumptions: vec!["Values, indices, dense input, and output are each counted once as transferred bytes".into(), "Latency is launch time plus max(memory time, arithmetic time) approximated by their sum".into(), "Strategy multipliers are heuristic and hardware-independent; no cache reuse or contention is modeled".into(), "Distribution skew is summarized by row_length_cv and sortedness is informational".into()], confidence, rationale })
    }
}
