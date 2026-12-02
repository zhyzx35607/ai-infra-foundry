use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    Invalid(String),
    DuplicateId(String),
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid input: {message}"),
            Self::DuplicateId(id) => write!(f, "duplicate request id: {id}"),
        }
    }
}

impl std::error::Error for PackError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub prompt_tokens: u32,
    pub output_budget: u32,
    pub arrival_ms: u64,
    pub deadline_ms: u64,
}

impl Request {
    #[must_use]
    pub fn reserved_tokens(&self) -> u64 {
        u64::from(self.prompt_tokens) + u64::from(self.output_budget)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatchCapacity {
    pub max_tokens: u64,
    pub max_sequences: usize,
    pub max_queue_delay_ms: u64,
    pub service_ms_per_token: u64,
    pub launch_overhead_ms: u64,
}

impl BatchCapacity {
    /// Validates that all mandatory capacity dimensions are positive.
    ///
    /// # Errors
    /// Returns `PackError::Invalid` when a required capacity is zero.
    pub fn validate(&self) -> Result<(), PackError> {
        if self.max_tokens == 0 || self.max_sequences == 0 || self.service_ms_per_token == 0 {
            return Err(PackError::Invalid(
                "token, sequence, and service-rate capacities must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Greedy,
    BestFit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Placement {
    pub request_id: String,
    pub batch_index: usize,
    pub queue_delay_ms: u64,
    pub estimated_completion_ms: u64,
    pub deadline_violated: bool,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BatchReport {
    pub index: usize,
    pub request_ids: Vec<String>,
    pub reserved_tokens: u64,
    pub padded_tokens: u64,
    pub utilization: f64,
    pub padding_waste: f64,
    pub start_ms: u64,
    pub completion_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PackReport {
    pub strategy: Strategy,
    pub batches: Vec<BatchReport>,
    pub placements: Vec<Placement>,
    pub total_reserved_tokens: u64,
    pub total_padded_tokens: u64,
    pub utilization: f64,
    pub padding_waste: f64,
    pub deadline_violations: usize,
}

#[derive(Clone)]
struct PlannedBatch {
    request_indices: Vec<usize>,
    reserved_tokens: u64,
    padded_tokens: u64,
    start_ms: u64,
    completion_ms: u64,
}

fn reschedule_batches(
    requests: &[Request],
    batches: &mut [PlannedBatch],
    from: usize,
    capacity: &BatchCapacity,
) {
    for index in from..batches.len() {
        let previous_completion = index
            .checked_sub(1)
            .map_or(0, |previous| batches[previous].completion_ms);
        let batch = &mut batches[index];
        let latest_arrival = batch
            .request_indices
            .iter()
            .map(|&request_index| requests[request_index].arrival_ms)
            .max()
            .unwrap_or(0);
        batch.start_ms = previous_completion.max(latest_arrival);
        batch.completion_ms = batch
            .start_ms
            .saturating_add(capacity.launch_overhead_ms)
            .saturating_add(
                batch
                    .padded_tokens
                    .saturating_mul(capacity.service_ms_per_token),
            );
    }
}

fn validate_requests(requests: &[Request], capacity: &BatchCapacity) -> Result<(), PackError> {
    let mut ids = BTreeSet::new();
    for request in requests {
        if request.id.is_empty() {
            return Err(PackError::Invalid("request id must not be empty".into()));
        }
        if !ids.insert(request.id.as_str()) {
            return Err(PackError::DuplicateId(request.id.clone()));
        }
        if request.prompt_tokens == 0 || request.output_budget == 0 {
            return Err(PackError::Invalid(format!(
                "request {} must have positive prompt and output tokens",
                request.id
            )));
        }
        if request.deadline_ms < request.arrival_ms {
            return Err(PackError::Invalid(format!(
                "request {} deadline precedes arrival",
                request.id
            )));
        }
        if request.reserved_tokens() > capacity.max_tokens {
            return Err(PackError::Invalid(format!(
                "request {} reserves {} tokens, exceeding batch capacity {}",
                request.id,
                request.reserved_tokens(),
                capacity.max_tokens
            )));
        }
    }
    Ok(())
}

fn batch_work(requests: &[Request], indices: &[usize]) -> (u64, u64) {
    let reserved = indices
        .iter()
        .map(|&index| requests[index].reserved_tokens())
        .sum();
    let max_sequence = indices
        .iter()
        .map(|&index| requests[index].reserved_tokens())
        .max()
        .unwrap_or(0);
    (reserved, max_sequence * indices.len() as u64)
}

fn greedy_order(requests: &[Request]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..requests.len()).collect();
    order.sort_by_key(|&index| {
        (
            requests[index].arrival_ms,
            requests[index].deadline_ms,
            requests[index].id.clone(),
        )
    });
    order
}

fn best_fit_order(requests: &[Request]) -> Vec<usize> {
    let mut order = greedy_order(requests);
    order.sort_by_key(|&index| {
        (
            requests[index].reserved_tokens(),
            requests[index].arrival_ms,
            requests[index].deadline_ms,
            requests[index].id.clone(),
        )
    });
    order
}

fn build_batches(
    requests: &[Request],
    capacity: &BatchCapacity,
    strategy: Strategy,
) -> Vec<PlannedBatch> {
    let order = match strategy {
        Strategy::Greedy => greedy_order(requests),
        Strategy::BestFit => best_fit_order(requests),
    };
    let mut batches: Vec<PlannedBatch> = Vec::new();
    for request_index in order {
        let request = &requests[request_index];
        let tokens = request.reserved_tokens();
        let available_at = batches.last().map_or(request.arrival_ms, |batch| {
            batch.completion_ms.max(request.arrival_ms)
        });
        let compatible: Vec<(usize, u64)> = batches
            .iter()
            .enumerate()
            .filter_map(|(index, batch)| {
                let previous_completion = index
                    .checked_sub(1)
                    .map_or(0, |previous| batches[previous].completion_ms);
                let latest_arrival = batch
                    .request_indices
                    .iter()
                    .map(|&member| requests[member].arrival_ms)
                    .max()
                    .unwrap_or(0)
                    .max(request.arrival_ms);
                let start = previous_completion.max(latest_arrival);
                let delay = start.saturating_sub(request.arrival_ms);
                (batch.request_indices.len() < capacity.max_sequences
                    && batch.reserved_tokens.saturating_add(tokens) <= capacity.max_tokens
                    && delay <= capacity.max_queue_delay_ms)
                    .then_some((index, delay))
            })
            .collect();
        let chosen = match strategy {
            Strategy::Greedy => compatible.first().copied(),
            Strategy::BestFit => compatible.iter().copied().min_by_key(|&(index, _)| {
                let projected = batches[index].reserved_tokens + tokens;
                (capacity.max_tokens - projected, index)
            }),
        };
        if let Some((batch_index, _)) = chosen {
            let batch = &mut batches[batch_index];
            batch.request_indices.push(request_index);
            batch.reserved_tokens += tokens;
            batch.padded_tokens = batch_work(requests, &batch.request_indices).1;
            reschedule_batches(requests, &mut batches, batch_index, capacity);
        } else {
            let start_ms = available_at;
            let completion_ms = request
                .arrival_ms
                .max(start_ms)
                .saturating_add(capacity.launch_overhead_ms)
                .saturating_add(tokens.saturating_mul(capacity.service_ms_per_token));
            batches.push(PlannedBatch {
                request_indices: vec![request_index],
                reserved_tokens: tokens,
                padded_tokens: tokens,
                start_ms,
                completion_ms,
            });
            let batch_index = batches.len() - 1;
            reschedule_batches(requests, &mut batches, batch_index, capacity);
        }
    }
    batches
}

/// Packs requests and computes deterministic capacity, utilization, and deadline reports.
///
/// # Errors
/// Returns an error for invalid capacities, invalid requests, duplicate IDs, or requests
/// whose reservations exceed the token capacity.
pub fn pack(
    requests: &[Request],
    capacity: &BatchCapacity,
    strategy: Strategy,
) -> Result<PackReport, PackError> {
    capacity.validate()?;
    validate_requests(requests, capacity)?;
    let planned = build_batches(requests, capacity, strategy);
    let mut batch_reports = Vec::with_capacity(planned.len());
    let mut placements = Vec::with_capacity(requests.len());
    let mut violations = 0;
    let mut total_reserved = 0u64;
    let mut total_padded = 0u64;
    for (batch_index, batch) in planned.iter().enumerate() {
        let request_ids: Vec<String> = batch
            .request_indices
            .iter()
            .map(|&index| requests[index].id.clone())
            .collect();
        let batch_utilization = if batch.padded_tokens == 0 {
            0.0
        } else {
            batch.reserved_tokens as f64 / batch.padded_tokens as f64
        };
        for &index in &batch.request_indices {
            let request = &requests[index];
            let queue_delay = batch.start_ms.saturating_sub(request.arrival_ms);
            let violated = batch.completion_ms > request.deadline_ms;
            violations += usize::from(violated);
            placements.push(Placement {
                request_id: request.id.clone(),
                batch_index,
                queue_delay_ms: queue_delay,
                estimated_completion_ms: batch.completion_ms,
                deadline_violated: violated,
                explanation: format!(
                    "reserved {} tokens in batch {} with {} sequences and {:.3} utilization{}",
                    request.reserved_tokens(),
                    batch_index,
                    batch.request_indices.len(),
                    batch_utilization,
                    if violated {
                        "; estimated completion exceeds deadline"
                    } else {
                        ""
                    }
                ),
            });
        }
        total_reserved += batch.reserved_tokens;
        total_padded += batch.padded_tokens;
        batch_reports.push(BatchReport {
            index: batch_index,
            request_ids,
            reserved_tokens: batch.reserved_tokens,
            padded_tokens: batch.padded_tokens,
            utilization: batch_utilization,
            padding_waste: 1.0 - batch_utilization,
            start_ms: batch.start_ms,
            completion_ms: batch.completion_ms,
        });
    }
    placements.sort_by_key(|placement| placement.request_id.clone());
    let utilization = if total_padded == 0 {
        0.0
    } else {
        total_reserved as f64 / total_padded as f64
    };
    Ok(PackReport {
        strategy,
        batches: batch_reports,
        placements,
        total_reserved_tokens: total_reserved,
        total_padded_tokens: total_padded,
        utilization,
        padding_waste: 1.0 - utilization,
        deadline_violations: violations,
    })
}

#[must_use]
pub fn seeded_workload(seed: u64, count: usize, max_arrival_ms: u64) -> Vec<Request> {
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for index in 0..count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let prompt_tokens = 8 + (state % 249) as u32;
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let output_budget = 8 + (state % 249) as u32;
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let arrival_ms = if max_arrival_ms == 0 {
            0
        } else {
            state % max_arrival_ms
        };
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let slack_ms = 10 + state % 100;
        requests.push(Request {
            id: format!("req-{index:06}"),
            prompt_tokens,
            output_budget,
            arrival_ms,
            deadline_ms: arrival_ms.saturating_add(slack_ms),
        });
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capacity() -> BatchCapacity {
        BatchCapacity {
            max_tokens: 100,
            max_sequences: 2,
            max_queue_delay_ms: 100,
            service_ms_per_token: 1,
            launch_overhead_ms: 1,
        }
    }

    fn request(id: &str, prompt: u32, output: u32, arrival: u64, deadline: u64) -> Request {
        Request {
            id: id.into(),
            prompt_tokens: prompt,
            output_budget: output,
            arrival_ms: arrival,
            deadline_ms: deadline,
        }
    }

    #[test]
    fn enforces_capacity_and_accounts_padding_independently() {
        let requests = vec![
            request("a", 10, 10, 0, 100),
            request("b", 15, 5, 0, 100),
            request("c", 20, 10, 0, 100),
        ];
        let report = pack(&requests, &capacity(), Strategy::Greedy).unwrap();
        assert_eq!(report.batches.len(), 2);
        assert!(report
            .batches
            .iter()
            .all(|batch| batch.request_ids.len() <= 2));
        assert!(report
            .batches
            .iter()
            .all(|batch| batch.reserved_tokens <= 100));
        let reserved: u64 = report
            .batches
            .iter()
            .map(|batch| batch.reserved_tokens)
            .sum();
        let padded: u64 = report.batches.iter().map(|batch| batch.padded_tokens).sum();
        assert_eq!(report.total_reserved_tokens, reserved);
        assert_eq!(report.total_padded_tokens, padded);
        assert_eq!(report.utilization, reserved as f64 / padded as f64);
    }

    #[test]
    fn rejects_oversized_requests() {
        let err = pack(
            &[request("large", 80, 30, 0, 100)],
            &capacity(),
            Strategy::Greedy,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeding batch capacity"));
    }

    #[test]
    fn both_strategies_are_deterministic() {
        let requests = seeded_workload(17, 30, 8);
        let mut test_capacity = capacity();
        test_capacity.max_tokens = 600;
        for strategy in [Strategy::Greedy, Strategy::BestFit] {
            assert_eq!(
                pack(&requests, &test_capacity, strategy).unwrap(),
                pack(&requests, &test_capacity, strategy).unwrap()
            );
        }
    }
}
