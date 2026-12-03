use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub id: String,
    pub rows: u64,
    pub key_bytes: u32,
    pub null_rate: f64,
    pub k: u64,
    pub memory_budget_bytes: u64,
    #[serde(default = "default_row_id_bytes")]
    pub row_id_bytes: u32,
}

fn default_row_id_bytes() -> u32 { 8 }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HardwareCosts {
    pub memory_bandwidth_bytes_per_s: u64,
    pub compare_cost_ns: f64,
    #[serde(default = "default_spill_penalty")]
    pub spill_penalty: f64,
    #[serde(default = "default_memory_safety_factor")]
    pub memory_safety_factor: f64,
}

fn default_spill_penalty() -> f64 { 4.0 }
fn default_memory_safety_factor() -> f64 { 1.15 }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub workload: Workload,
    pub hardware: HardwareCosts,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy { FullSort, SelectionTopK, HeapTopK }

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    pub strategy: Strategy,
    pub estimated_comparisons: f64,
    pub memory_movement_bytes: u64,
    pub working_memory_bytes: u64,
    pub budget_required_bytes: u64,
    pub budget_fits: bool,
    pub spill_risk: f64,
    pub estimated_cost_ns: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub workload_id: String,
    pub chosen_strategy: Strategy,
    pub candidates: Vec<Candidate>,
    pub explanation: String,
    pub assumptions: Vec<String>,
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        let workload = &self.workload;
        if workload.id.trim().is_empty() { return Err("id must not be empty".into()); }
        if workload.rows == 0 { return Err("rows must be positive".into()); }
        if workload.key_bytes == 0 || workload.key_bytes > 4096 { return Err("key_bytes must be in 1..=4096".into()); }
        if workload.row_id_bytes == 0 || workload.row_id_bytes > 64 { return Err("row_id_bytes must be in 1..=64".into()); }
        if workload.k == 0 || workload.k > workload.rows { return Err("k must be in 1..=rows".into()); }
        if !workload.null_rate.is_finite() || !(0.0..=1.0).contains(&workload.null_rate) { return Err("null_rate must be finite and in [0, 1]".into()); }
        if workload.memory_budget_bytes == 0 { return Err("memory_budget_bytes must be positive".into()); }
        if self.hardware.memory_bandwidth_bytes_per_s == 0 { return Err("memory bandwidth must be positive".into()); }
        if !self.hardware.compare_cost_ns.is_finite() || self.hardware.compare_cost_ns <= 0.0 { return Err("compare_cost_ns must be finite and positive".into()); }
        if !self.hardware.spill_penalty.is_finite() || self.hardware.spill_penalty < 1.0 { return Err("spill_penalty must be finite and at least 1".into()); }
        if !self.hardware.memory_safety_factor.is_finite() || self.hardware.memory_safety_factor < 1.0 { return Err("memory_safety_factor must be finite and at least 1".into()); }
        workload.rows.checked_mul((workload.key_bytes + workload.row_id_bytes) as u64).ok_or("column byte size overflow")?;
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        self.validate()?;
        let w = &self.workload;
        let h = &self.hardware;
        let row_bytes = (w.key_bytes + w.row_id_bytes) as u64;
        let input_bytes = w.rows.checked_mul(row_bytes).ok_or("input byte size overflow")?;
        let null_adjustment = 1.0 - w.null_rate * 0.15;
        let n = w.rows as f64;
        let k = w.k as f64;
        let log_n = n.log2().max(1.0);
        let log_k = k.log2().max(1.0);
        let selection_bytes = w.rows.checked_mul(row_bytes).and_then(|v| v.checked_add(w.k.checked_mul(row_bytes)?)).ok_or("selection memory estimate overflow")?;
        let heap_bytes = w.k.checked_mul(row_bytes).ok_or("heap memory estimate overflow")?;
        let selection_comparisons = if w.k as f64 / n >= 0.75 {
            n * log_n * null_adjustment
        } else {
            n * (2.0 + log_k * 0.35) * null_adjustment
        };
        let selection_movement = if w.k as f64 / n >= 0.75 {
            input_bytes.saturating_mul(2)
        } else {
            input_bytes.saturating_add(w.k.saturating_mul(row_bytes))
        };
        let specs = [
            (Strategy::FullSort, n * log_n * null_adjustment, input_bytes.saturating_mul(2), input_bytes),
            (Strategy::SelectionTopK, selection_comparisons, selection_movement, if w.k as f64 / n >= 0.75 { input_bytes } else { selection_bytes }),
            (Strategy::HeapTopK, n * log_k * null_adjustment, input_bytes.saturating_add(w.k.saturating_mul(row_bytes).saturating_mul(2)), heap_bytes),
        ];
        let bandwidth_ns = input_bytes as f64 / h.memory_bandwidth_bytes_per_s as f64 * 1e9;
        let candidates: Vec<Candidate> = specs.into_iter().map(|(strategy, comparisons, movement, working)| {
            let required = (working as f64 * h.memory_safety_factor).ceil().min(u64::MAX as f64) as u64;
            let ratio = required as f64 / w.memory_budget_bytes as f64;
            let spill_risk = if ratio <= 1.0 { 0.0 } else { (1.0 - 1.0 / ratio).min(1.0) };
            let comparison_ns = comparisons * h.compare_cost_ns;
            let movement_ns = movement as f64 / h.memory_bandwidth_bytes_per_s as f64 * 1e9;
            let cost = (comparison_ns + movement_ns + bandwidth_ns) * (1.0 + spill_risk * (h.spill_penalty - 1.0));
            Candidate { strategy, estimated_comparisons: comparisons, memory_movement_bytes: movement,
                working_memory_bytes: working, budget_required_bytes: required, budget_fits: required <= w.memory_budget_bytes,
                spill_risk, estimated_cost_ns: cost }
        }).collect();
        let selected = candidates.iter().filter(|candidate| candidate.budget_fits).min_by(|a, b| a.estimated_cost_ns.total_cmp(&b.estimated_cost_ns))
            .or_else(|| candidates.iter().min_by(|a, b| a.estimated_cost_ns.total_cmp(&b.estimated_cost_ns)))
            .ok_or("no strategy candidates")?;
        let explanation = if selected.budget_fits {
            format!("{} has the lowest estimated cost among strategies that fit the memory budget ({} bytes required, {} bytes available).", strategy_name(selected.strategy), selected.budget_required_bytes, w.memory_budget_bytes)
        } else {
            format!("No strategy fits the memory budget; {} has the lowest spill-adjusted estimated cost and has {:.1}% estimated spill risk.", strategy_name(selected.strategy), selected.spill_risk * 100.0)
        };
        Ok(Plan { workload_id: w.id.clone(), chosen_strategy: selected.strategy, candidates, explanation,
            assumptions: vec!["Comparisons use n log2(n) for full sort, a partition-plus-small-sort heuristic for selection, and n log2(k) for a bounded heap.".into(),
                "Working memory includes key bytes and row identifiers, multiplied by the configurable safety factor for budget checks.".into(),
                "Spill risk is the fractional excess over budget, capped at 100%; its cost multiplier is configurable.".into(),
                "Nulls reduce effective comparison work by up to 15%; memory traffic assumes contiguous input and no cache reuse.".into()] })
    }
}

fn strategy_name(strategy: Strategy) -> &'static str {
    match strategy { Strategy::FullSort => "full_sort", Strategy::SelectionTopK => "selection_top_k", Strategy::HeapTopK => "heap_top_k" }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepInput {
    pub base: Input,
    pub row_counts: Vec<u64>,
    pub key_widths: Vec<u32>,
    pub null_rates: Vec<f64>,
    pub k_values: Vec<u64>,
    pub memory_budgets: Vec<u64>,
}

impl SweepInput {
    pub fn plans(&self) -> Result<Vec<Plan>, String> {
        if self.row_counts.is_empty() || self.key_widths.is_empty() || self.null_rates.is_empty() || self.k_values.is_empty() || self.memory_budgets.is_empty() {
            return Err("sweep dimensions must not be empty".into());
        }
        let count = self.row_counts.len().checked_mul(self.key_widths.len()).and_then(|v| v.checked_mul(self.null_rates.len())).and_then(|v| v.checked_mul(self.k_values.len())).and_then(|v| v.checked_mul(self.memory_budgets.len())).ok_or("sweep size overflow")?;
        if count > 100_000 { return Err("sweep exceeds 100000 cases".into()); }
        let mut plans = Vec::with_capacity(count);
        for rows in &self.row_counts { for key_bytes in &self.key_widths { for null_rate in &self.null_rates { for k in &self.k_values { for budget in &self.memory_budgets {
            let mut input = self.base.clone();
            input.workload.rows = *rows; input.workload.key_bytes = *key_bytes; input.workload.null_rate = *null_rate;
            input.workload.k = *k; input.workload.memory_budget_bytes = *budget;
            input.workload.id = format!("{}-r{}-w{}-n{}-k{}-m{}", self.base.workload.id, rows, key_bytes, null_rate, k, budget);
            plans.push(input.plan()?);
        }}}}}
        Ok(plans)
    }
}
