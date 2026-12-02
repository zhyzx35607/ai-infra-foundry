use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const S3_MIN_PART: u64 = 5 * 1024 * 1024;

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
    #[serde(default = "default_min_final_part")]
    pub min_final_part_size_bytes: u64,
}

fn default_min_final_part() -> u64 {
    1
}

impl UploadModel {
    pub fn validate(&self) -> Result<(), String> {
        if self.object_size_bytes == 0 {
            return Err("object_size_bytes must be positive".into());
        }
        if self.min_part_size_bytes == 0 || self.max_part_size_bytes < self.min_part_size_bytes {
            return Err("part size bounds must be positive and ordered".into());
        }
        if self.max_parts == 0 || self.max_parts > 10_000 {
            return Err("max_parts must be in 1..=10000".into());
        }
        if self.max_part_size_bytes > 5 * 1024 * 1024 * 1024 {
            return Err("max_part_size_bytes exceeds the S3 5 GiB part limit".into());
        }
        if self.min_final_part_size_bytes == 0
            || self.min_final_part_size_bytes > self.max_part_size_bytes
        {
            return Err(
                "min_final_part_size_bytes must be positive and no larger than max_part_size_bytes"
                    .into(),
            );
        }
        if self.max_concurrency == 0 {
            return Err("max_concurrency must be positive".into());
        }
        if self.memory_budget_bytes == 0 {
            return Err("memory_budget_bytes must be positive".into());
        }
        if !self.retry_probability.is_finite() || !(0.0..=1.0).contains(&self.retry_probability) {
            return Err("retry_probability must be finite and in [0, 1]".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Part {
    pub number: u32,
    pub offset_bytes: u64,
    pub size_bytes: u64,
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
    pub parts: Vec<Part>,
}

fn ceil_div(n: u64, d: u64) -> u64 {
    n / d + u64::from(!n.is_multiple_of(d))
}

pub fn plan(model: &UploadModel) -> Result<Plan, String> {
    model.validate()?;
    let required = ceil_div(model.object_size_bytes, u64::from(model.max_parts));
    let service_minimum = if model.object_size_bytes <= model.max_part_size_bytes {
        1
    } else {
        S3_MIN_PART
    };
    let low = model.min_part_size_bytes.max(service_minimum).max(required);
    let high = model.max_part_size_bytes.min(model.object_size_bytes);
    if low > high {
        return Ok(infeasible(
            format!(
                "no legal part size: need at least {required} bytes to stay within {} parts",
                model.max_parts
            ),
            0,
        ));
    }
    let concurrency_cap = u64::from(model.max_concurrency).min(model.memory_budget_bytes / low);
    if concurrency_cap == 0 {
        return Ok(infeasible(
            format!(
                "memory budget {} cannot buffer one minimum feasible part of {low} bytes",
                model.memory_budget_bytes
            ),
            0,
        ));
    }
    let mut candidates = vec![low, high];
    for part_count in 1..=model.max_parts {
        let count = u64::from(part_count);
        let minimum_for_count = ceil_div(model.object_size_bytes, count);
        let maximum_for_count =
            (model.object_size_bytes - model.min_final_part_size_bytes) / count + 1;
        let lower = low.max(minimum_for_count);
        let upper = high.min(maximum_for_count);
        if lower <= upper {
            candidates.push(lower);
            candidates.push(upper);
            candidates.push((model.memory_budget_bytes / concurrency_cap).clamp(lower, upper));
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    let retry_factor = expected_retry_attempts(model.retry_probability, model.max_retries);
    let mut best: Option<(f64, u64, u32, u64, f64, u64)> = None;
    for size in &candidates {
        let count = ceil_div(model.object_size_bytes, *size);
        if count > u64::from(model.max_parts) {
            continue;
        }
        let final_size = model.object_size_bytes - (count - 1) * *size;
        if final_size < model.min_final_part_size_bytes {
            continue;
        }
        let concurrency = concurrency_cap
            .min(model.memory_budget_bytes / *size)
            .min(count)
            .max(1) as u32;
        let memory = u64::from(concurrency).saturating_mul(*size);
        if memory > model.memory_budget_bytes {
            continue;
        }
        let waste = count.saturating_sub(1) as f64 * *size as f64 * retry_factor;
        let expected_requests = count as f64 * (1.0 + retry_factor) + 1.0;
        let score = model.object_size_bytes as f64 + waste + expected_requests * 65_536.0;
        let candidate = (score, *size, concurrency, count, waste, memory);
        if best.as_ref().is_none_or(|current| {
            candidate.0.total_cmp(&current.0).is_lt()
                || (candidate.0 == current.0 && candidate.1 < current.1)
        }) {
            best = Some(candidate);
        }
    }
    let Some((_, size, concurrency, count, waste, memory)) = best else {
        return Ok(infeasible(
            "no candidate satisfies memory and part-count limits".into(),
            candidates.len() as u32,
        ));
    };
    let expected_requests = count as f64 * (1.0 + retry_factor) + 1.0;
    let parts = make_parts(model.object_size_bytes, size, count as u32);
    Ok(Plan {
        feasible: true,
        diagnostics: vec![format!(
            "evaluated {} distinct legal part sizes",
            candidates.len()
        )],
        part_size_bytes: Some(size),
        part_count: Some(count as u32),
        concurrency: Some(concurrency),
        expected_transfer_bytes: Some(model.object_size_bytes as f64 + waste),
        request_count: Some(count + 1),
        expected_request_count: Some(expected_requests),
        buffered_memory_bytes: Some(memory),
        expected_retry_waste_bytes: Some(waste),
        recoverable_progress_bytes: Some(model.object_size_bytes.saturating_sub(size)),
        search_evaluations: candidates.len() as u32,
        parts,
    })
}

fn make_parts(object_size: u64, size: u64, count: u32) -> Vec<Part> {
    (0..count)
        .map(|index| {
            let offset = u64::from(index) * size;
            Part {
                number: index + 1,
                offset_bytes: offset,
                size_bytes: (object_size - offset).min(size),
            }
        })
        .collect()
}

fn infeasible(message: String, evaluations: u32) -> Plan {
    Plan {
        feasible: false,
        diagnostics: vec![message],
        part_size_bytes: None,
        part_count: None,
        concurrency: None,
        expected_transfer_bytes: None,
        request_count: None,
        expected_request_count: None,
        buffered_memory_bytes: None,
        expected_retry_waste_bytes: None,
        recoverable_progress_bytes: None,
        search_evaluations: evaluations,
        parts: Vec::new(),
    }
}

fn expected_retry_attempts(probability: f64, max_retries: u32) -> f64 {
    let mut reaching = 1.0;
    let mut retries = 0.0;
    for _ in 0..max_retries {
        reaching *= probability;
        retries += reaching;
    }
    retries
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub version: u32,
    pub object_size_bytes: u64,
    pub part_size_bytes: u64,
    pub part_count: u32,
    pub plan_fingerprint: String,
    pub completed_parts: BTreeMap<u32, String>,
}

impl Checkpoint {
    pub fn new(plan: &Plan, object_size_bytes: u64) -> Result<Self, String> {
        if !plan.feasible {
            return Err("cannot checkpoint an infeasible plan".into());
        }
        let part_size_bytes = plan.part_size_bytes.ok_or("plan is missing part size")?;
        let part_count = plan.part_count.ok_or("plan is missing part count")?;
        if plan
            .parts
            .last()
            .map(|part| part.offset_bytes.saturating_add(part.size_bytes))
            != Some(object_size_bytes)
        {
            return Err("object size does not match the plan".into());
        }
        Ok(Self {
            version: 1,
            object_size_bytes,
            part_size_bytes,
            part_count,
            plan_fingerprint: plan_fingerprint(plan)?,
            completed_parts: BTreeMap::new(),
        })
    }

    pub fn validate(&self, plan: &Plan) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("unsupported checkpoint version {}", self.version));
        }
        if !plan.feasible
            || plan.part_size_bytes != Some(self.part_size_bytes)
            || plan.part_count != Some(self.part_count)
            || plan
                .parts
                .last()
                .map(|p| p.offset_bytes.saturating_add(p.size_bytes))
                != Some(self.object_size_bytes)
            || plan_fingerprint(plan)? != self.plan_fingerprint
        {
            return Err("checkpoint does not match the reconstructed plan".into());
        }
        if plan.parts.len() != self.part_count as usize
            || plan.parts.iter().enumerate().any(|(index, part)| {
                part.number != index as u32 + 1
                    || part.offset_bytes != (index as u64) * self.part_size_bytes
                    || part.size_bytes == 0
                    || part.size_bytes > self.part_size_bytes
            })
        {
            return Err("reconstructed plan has invalid part boundaries".into());
        }
        for (&number, digest) in &self.completed_parts {
            if number == 0 || number > self.part_count {
                return Err(format!("completed part {number} is out of range"));
            }
            if !valid_sha256_digest(digest) {
                return Err(format!(
                    "completed part {number} has an invalid SHA-256 digest"
                ));
            }
        }
        Ok(())
    }

    pub fn record_completed(
        &mut self,
        part_number: u32,
        digest: &str,
        plan: &Plan,
    ) -> Result<(), String> {
        self.validate(plan)?;
        if part_number == 0 || part_number > self.part_count {
            return Err(format!("part {part_number} is out of range"));
        }
        if !valid_sha256_digest(digest) {
            return Err("digest must be sha256 followed by 64 hexadecimal characters".into());
        }
        self.completed_parts.insert(part_number, digest.to_owned());
        Ok(())
    }

    pub fn pending_parts<'a>(&self, plan: &'a Plan) -> Result<Vec<&'a Part>, String> {
        self.validate(plan)?;
        Ok(plan
            .parts
            .iter()
            .filter(|part| !self.completed_parts.contains_key(&part.number))
            .collect())
    }
}

fn plan_fingerprint(plan: &Plan) -> Result<String, String> {
    let bytes =
        serde_json::to_vec(&plan.parts).map_err(|error| format!("cannot encode plan: {error}"))?;
    // A stable FNV-1a identity catches accidental checkpoint/plan mismatches. Part digests
    // remain SHA-256 values supplied by the uploader and are validated independently.
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    Ok(format!("fnv1a64:{hash:016x}"))
}

fn valid_sha256_digest(digest: &str) -> bool {
    digest
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub fn simulate_recovery(
    checkpoint: &Checkpoint,
    plan: &Plan,
    failed_part: u32,
    retries: u32,
) -> Result<Recovery, String> {
    checkpoint.validate(plan)?;
    if failed_part == 0 || failed_part > checkpoint.part_count {
        return Err(format!("failed part {failed_part} is out of range"));
    }
    if retries > 1000 {
        return Err("retries must be in 0..=1000".into());
    }
    if checkpoint.completed_parts.contains_key(&failed_part) {
        return Err("failed part is already marked complete".into());
    }
    let pending = checkpoint.pending_parts(plan)?;
    let failed = plan
        .parts
        .get((failed_part - 1) as usize)
        .ok_or("failed part is missing")?;
    Ok(Recovery {
        completed_count: checkpoint.completed_parts.len() as u32,
        pending_part_numbers: pending.iter().map(|part| part.number).collect(),
        retry_part_number: failed_part,
        retry_attempts: retries + 1,
        retry_transfer_bytes: failed.size_bytes.saturating_mul(u64::from(retries + 1)),
        resumable_progress_bytes: checkpoint
            .completed_parts
            .keys()
            .map(|number| plan.parts[(*number - 1) as usize].size_bytes)
            .sum(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recovery {
    pub completed_count: u32,
    pub pending_part_numbers: Vec<u32>,
    pub retry_part_number: u32,
    pub retry_attempts: u32,
    pub retry_transfer_bytes: u64,
    pub resumable_progress_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> UploadModel {
        UploadModel {
            object_size_bytes: 50 * 1024 * 1024,
            min_part_size_bytes: 5 * 1024 * 1024,
            max_part_size_bytes: 64 * 1024 * 1024,
            max_parts: 10_000,
            max_concurrency: 4,
            memory_budget_bytes: 32 * 1024 * 1024,
            retry_probability: 0.1,
            max_retries: 3,
            min_final_part_size_bytes: 1,
        }
    }

    #[test]
    fn layouts_obey_service_bounds_at_minimum_and_maximum_part_counts() {
        for model in [
            sample(),
            UploadModel {
                object_size_bytes: 50 * 1024 * 1024,
                max_parts: 10,
                ..sample()
            },
        ] {
            let result = plan(&model).unwrap();
            assert!(result.feasible);
            assert!(result.parts.len() <= model.max_parts as usize);
            assert_eq!(result.parts.first().unwrap().offset_bytes, 0);
            assert_eq!(
                result.parts.last().unwrap().offset_bytes + result.parts.last().unwrap().size_bytes,
                model.object_size_bytes
            );
            assert!(result
                .parts
                .iter()
                .all(|part| part.size_bytes <= model.max_part_size_bytes
                    && part.size_bytes <= result.part_size_bytes.unwrap()));
            assert!(result
                .parts
                .iter()
                .take(result.parts.len().saturating_sub(1))
                .all(|part| part.size_bytes >= model.min_part_size_bytes.max(S3_MIN_PART)));
        }
    }

    #[test]
    fn infeasible_constraints_and_recovery_checkpoint_round_trip() {
        let mut model = sample();
        model.max_parts = 1;
        assert!(!plan(&model).unwrap().feasible);
        let model = sample();
        let result = plan(&model).unwrap();
        let mut checkpoint = Checkpoint::new(&result, model.object_size_bytes).unwrap();
        checkpoint
            .record_completed(1, &format!("sha256:{}", "a".repeat(64)), &result)
            .unwrap();
        let json = serde_json::to_string(&checkpoint).unwrap();
        let mut restored: Checkpoint = serde_json::from_str(&json).unwrap();
        let recovery = simulate_recovery(&restored, &result, 2, model.max_retries).unwrap();
        assert!(recovery.pending_part_numbers.contains(&2));
        assert_eq!(recovery.retry_attempts, model.max_retries + 1);
        assert_eq!(
            recovery.resumable_progress_bytes,
            result.parts[0].size_bytes
        );
        assert!(restored.record_completed(1, "", &result).is_err());
    }

    #[test]
    fn completed_part_digest_algorithm_encoding_and_value_are_validated() {
        let model = sample();
        let result = plan(&model).unwrap();
        let mut checkpoint = Checkpoint::new(&result, model.object_size_bytes).unwrap();
        for invalid in [
            "sha1:0000000000000000000000000000000000000000",
            "sha256:not-hex",
            "sha256:abcd",
        ] {
            assert!(
                checkpoint.record_completed(1, invalid, &result).is_err(),
                "accepted {invalid}"
            );
        }
        checkpoint
            .completed_parts
            .insert(1, format!("sha256:{}", "b".repeat(64)));
        assert!(checkpoint.validate(&result).is_ok());
        checkpoint
            .completed_parts
            .insert(1, format!("sha256:{}", "g".repeat(64)));
        assert!(checkpoint.validate(&result).is_err());
    }

    #[test]
    fn retry_expectation_is_bounded() {
        assert!((expected_retry_attempts(0.5, 2) - 0.75).abs() < f64::EPSILON);
        assert_eq!(expected_retry_attempts(1.0, 3), 3.0);
    }

    #[test]
    fn final_part_minimum_and_checkpoint_plan_binding_are_enforced() {
        let mut model = sample();
        model.object_size_bytes = 12 * 1024 * 1024;
        model.min_final_part_size_bytes = 4 * 1024 * 1024;
        let result = plan(&model).unwrap();
        assert!(result.feasible);
        assert!(result.parts.last().unwrap().size_bytes >= model.min_final_part_size_bytes);
        let checkpoint = Checkpoint::new(&result, model.object_size_bytes).unwrap();

        let mut changed_model = model.clone();
        changed_model.object_size_bytes += 1024;
        let changed_plan = plan(&changed_model).unwrap();
        assert!(checkpoint.validate(&changed_plan).is_err());
    }
}
