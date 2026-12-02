use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadModel {
    pub object_size_bytes: u64,
    pub min_part_size_bytes: u64,
    pub max_part_size_bytes: u64,
    pub max_parts: u32,
    pub max_concurrency: u32,
    pub memory_budget_bytes: u64,
    pub retry_probability: f64,
    pub max_retries: u32,
    #[serde(default = "default_candidates")]
    pub search_candidates: u32,
}

fn default_candidates() -> u32 { 256 }

impl UploadModel {
    pub fn validate(&self) -> Result<(), String> {
        if self.object_size_bytes == 0 { return Err("object_size_bytes must be positive".into()); }
        if self.min_part_size_bytes == 0 || self.max_part_size_bytes < self.min_part_size_bytes { return Err("part size bounds must be positive and ordered".into()); }
        if self.max_parts == 0 || self.max_parts > 10_000 { return Err("max_parts must be in 1..=10000".into()); }
        if self.max_part_size_bytes > 5 * 1024 * 1024 * 1024 { return Err("max_part_size_bytes exceeds the S3 5 GiB part limit".into()); }
        if self.max_concurrency == 0 { return Err("max_concurrency must be positive".into()); }
        if self.memory_budget_bytes == 0 { return Err("memory_budget_bytes must be positive".into()); }
        if !self.retry_probability.is_finite() || !(0.0..=1.0).contains(&self.retry_probability) { return Err("retry_probability must be finite and in [0, 1]".into()); }
        if self.search_candidates == 0 || self.search_candidates > 100_000 { return Err("search_candidates must be in 1..=100000".into()); }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub feasible: bool,
    pub diagnostics: Vec<String>,
    pub part_size_bytes: Option<u64>,
    pub part_count: Option<u32>,
    pub concurrency: Option<u32>,
    pub expected_transfer_bytes: Option<f64>,
    pub request_count: Option<u64>,
    pub expected_request_count: Option<f64>,
    pub buffered_memory_bytes: Option<u64>,
    pub expected_retry_waste_bytes: Option<f64>,
    pub recoverable_progress_bytes: Option<u64>,
    pub search_evaluations: u32,
}

fn ceil_div(n: u64, d: u64) -> u64 { n / d + u64::from(!n.is_multiple_of(d)) }

pub fn plan(model: &UploadModel) -> Result<Plan, String> {
    model.validate()?;
    let required = ceil_div(model.object_size_bytes, u64::from(model.max_parts));
    let service_minimum = if model.object_size_bytes <= model.max_part_size_bytes { 1 } else { 5 * 1024 * 1024 };
    let low = model.min_part_size_bytes.max(service_minimum).max(required);
    let high = model.max_part_size_bytes.min(model.object_size_bytes);
    if low > high {
        return Ok(infeasible(format!("no legal part size: need at least {required} bytes to stay within {} parts", model.max_parts), 0));
    }
    let concurrency_cap = u64::from(model.max_concurrency).min(model.memory_budget_bytes / low);
    if concurrency_cap == 0 {
        return Ok(infeasible(format!("memory budget {} cannot buffer one minimum feasible part of {low} bytes", model.memory_budget_bytes), 0));
    }
    let mut candidates = Vec::new();
    let n = model.search_candidates;
    for i in 0..n {
        let denominator = u64::from(n.saturating_sub(1).max(1));
        let offset = ((u128::from(high - low) * u128::from(i)) / u128::from(denominator)) as u64;
        candidates.push(low + offset);
    }
    candidates.extend([low, high, (model.memory_budget_bytes / concurrency_cap).clamp(low, high)]);
    candidates.sort_unstable();
    candidates.dedup();
    let retry_factor = expected_retry_attempts(model.retry_probability, model.max_retries);
    let mut best: Option<(f64, u64, u32, u64, f64, u64)> = None;
    for size in &candidates {
        let count = ceil_div(model.object_size_bytes, *size);
        if count > u64::from(model.max_parts) { continue; }
        let concurrency = concurrency_cap.min(model.memory_budget_bytes / *size).min(count).max(1) as u32;
        let memory = u64::from(concurrency).saturating_mul(*size);
        if memory > model.memory_budget_bytes { continue; }
        let waste = (count - 1) as f64 * *size as f64 * retry_factor;
        let expected_requests = count as f64 * (1.0 + retry_factor) + 1.0;
        let score = model.object_size_bytes as f64 + waste + expected_requests * 65_536.0;
        let candidate = (score, *size, concurrency, count, waste, memory);
        if best.as_ref().is_none_or(|current| candidate.0.total_cmp(&current.0).is_lt() || (candidate.0 == current.0 && candidate.1 < current.1)) { best = Some(candidate); }
    }
    let (_, size, concurrency, count, waste, memory) = best.expect("legal endpoint is feasible");
    let expected_requests = count as f64 * (1.0 + retry_factor) + 1.0;
    Ok(Plan { feasible: true, diagnostics: vec![format!("evaluated {} distinct legal part sizes", candidates.len())], part_size_bytes: Some(size), part_count: Some(count as u32), concurrency: Some(concurrency), expected_transfer_bytes: Some(model.object_size_bytes as f64 + waste), request_count: Some(count + 1), expected_request_count: Some(expected_requests), buffered_memory_bytes: Some(memory), expected_retry_waste_bytes: Some(waste), recoverable_progress_bytes: Some(model.object_size_bytes.saturating_sub(size)), search_evaluations: candidates.len() as u32 })
}

fn infeasible(message: String, evaluations: u32) -> Plan {
    Plan { feasible: false, diagnostics: vec![message], part_size_bytes: None, part_count: None, concurrency: None, expected_transfer_bytes: None, request_count: None, expected_request_count: None, buffered_memory_bytes: None, expected_retry_waste_bytes: None, recoverable_progress_bytes: None, search_evaluations: evaluations }
}

fn expected_retry_attempts(probability: f64, max_retries: u32) -> f64 {
    let mut probability_of_reaching_attempt = 1.0;
    let mut expected_retries = 0.0;
    for _ in 0..max_retries {
        probability_of_reaching_attempt *= probability;
        expected_retries += probability_of_reaching_attempt;
    }
    expected_retries
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> UploadModel { UploadModel { object_size_bytes: 50 * 1024 * 1024, min_part_size_bytes: 5 * 1024 * 1024, max_part_size_bytes: 64 * 1024 * 1024, max_parts: 10_000, max_concurrency: 4, memory_budget_bytes: 32 * 1024 * 1024, retry_probability: 0.1, max_retries: 3, search_candidates: 64 } }
    #[test]
    fn plan_obeys_memory_parts_progress_and_cost_invariants() {
        let model = sample(); let p = plan(&model).unwrap();
        assert!(p.feasible); assert!(p.buffered_memory_bytes.unwrap() <= model.memory_budget_bytes);
        assert!(p.part_count.unwrap() <= model.max_parts);
        assert_eq!(p.recoverable_progress_bytes.unwrap(), model.object_size_bytes - p.part_size_bytes.unwrap());
        assert!(p.expected_transfer_bytes.unwrap() >= model.object_size_bytes as f64);
    }
    #[test]
    fn reports_infeasible_memory_and_part_bounds() {
        let mut m = sample(); m.memory_budget_bytes = 1024 * 1024; assert!(!plan(&m).unwrap().feasible);
        let mut m = sample(); m.max_part_size_bytes = 1024 * 1024; assert!(plan(&m).is_err());
    }

    #[test]
    fn bounded_retry_expectation_and_service_constraints() {
        assert!((expected_retry_attempts(0.5, 2) - 0.75).abs() < f64::EPSILON);
        assert_eq!(expected_retry_attempts(1.0, 3), 3.0);
        let mut model = sample(); model.min_part_size_bytes = 1; model.max_part_size_bytes = 4 * 1024 * 1024;
        assert!(!plan(&model).unwrap().feasible);
    }
}
