#![allow(clippy::cast_precision_loss)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub rows: u64,
    pub value_width_bytes: u32,
    pub selectivities: Vec<f64>,
    pub batch_width: u32,
    #[serde(default = "default_line")]
    pub cache_line_bytes: u32,
    #[serde(default = "default_cache")]
    pub cache_residency: f64,
    #[serde(default = "default_predicate_cost")]
    pub scalar_predicate_cycles: f64,
    #[serde(default = "default_vector_cost")]
    pub vector_predicate_cycles_per_lane: f64,
    #[serde(default = "default_setup")]
    pub vector_batch_setup_cycles: f64,
    #[serde(default = "default_bitmap_op")]
    pub bitmap_predicate_cycles_per_row: f64,
    #[serde(default = "default_memory_cost")]
    pub cycles_per_cache_line: f64,
    #[serde(default = "default_emit_cost")]
    pub scalar_emit_cycles: f64,
    #[serde(default = "default_bitmap_emit")]
    pub bitmap_emit_cycles_per_row: f64,
    #[serde(default = "default_select_cost")]
    pub select_cycles_per_row: f64,
    #[serde(default = "default_predicates")]
    pub predicate_selectivities: Vec<f64>,
}

const fn default_line() -> u32 {
    64
}
const fn default_cache() -> f64 {
    0.25
}
const fn default_predicate_cost() -> f64 {
    3.0
}
const fn default_vector_cost() -> f64 {
    0.45
}
const fn default_setup() -> f64 {
    8.0
}
const fn default_bitmap_op() -> f64 {
    0.65
}
const fn default_memory_cost() -> f64 {
    4.0
}
const fn default_emit_cost() -> f64 {
    1.2
}
const fn default_bitmap_emit() -> f64 {
    0.04
}
const fn default_select_cost() -> f64 {
    0.08
}
const fn default_predicates() -> Vec<f64> {
    Vec::new()
}

#[derive(Clone, Debug, Serialize)]
pub struct Estimate {
    pub strategy: String,
    pub estimated_cycles: f64,
    pub input_bytes: u64,
    pub memory_traffic_bytes: u64,
    pub output_rows: u64,
    pub bitmap_bytes: u64,
    pub attribution: Attribution,
}

#[derive(Clone, Debug, Serialize)]
pub struct Attribution {
    pub predicate_cycles: f64,
    pub memory_cycles: f64,
    pub materialization_cycles: f64,
    pub output_cycles: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Combination {
    pub predicate_order: Vec<usize>,
    pub intermediate_rows: Vec<u64>,
    pub estimated_cycles: f64,
    pub strategy: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub rows: u64,
    pub selectivity: f64,
    pub estimated_output_rows: u64,
    pub estimates: Vec<Estimate>,
    pub ranking: Vec<String>,
    pub combination: Option<Combination>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Output {
    pub assumptions: Vec<String>,
    pub plans: Vec<Plan>,
}

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for Error {}

fn ceil_div(value: u64, divisor: u64) -> u64 {
    value / divisor + u64::from(!value.is_multiple_of(divisor))
}
fn bytes(rows: u64, width: u32) -> u64 {
    rows.saturating_mul(u64::from(width))
}
fn rounded_rows(rows: u64, selectivity: f64) -> u64 {
    ((rows as f64 * selectivity).round()).clamp(0.0, rows as f64) as u64
}

fn scan_cycles(s: &Scenario, traffic: u64) -> f64 {
    let lines = ceil_div(traffic, u64::from(s.cache_line_bytes));
    lines as f64 * s.cycles_per_cache_line * (1.0 - s.cache_residency * 0.75)
}

fn estimate(s: &Scenario, sel: f64, strategy: &str) -> Estimate {
    let output_rows = rounded_rows(s.rows, sel);
    let input_bytes = bytes(s.rows, s.value_width_bytes);
    let (
        predicate_cycles,
        memory_traffic_bytes,
        bitmap_bytes,
        materialization_cycles,
        output_cycles,
    ) = match strategy {
        "scalar" => (
            s.rows as f64 * s.scalar_predicate_cycles,
            input_bytes.saturating_add(bytes(output_rows, s.value_width_bytes)),
            0,
            0.0,
            output_rows as f64 * s.scalar_emit_cycles,
        ),
        "simd" => {
            let batches = ceil_div(s.rows, u64::from(s.batch_width));
            (
                s.rows as f64 * s.vector_predicate_cycles_per_lane
                    + batches as f64 * s.vector_batch_setup_cycles,
                input_bytes.saturating_add(bytes(output_rows, s.value_width_bytes)),
                0,
                0.0,
                output_rows as f64 * s.scalar_emit_cycles,
            )
        }
        "bitmap" => {
            let bitmap_bytes = ceil_div(s.rows, 8);
            let traffic = input_bytes
                .saturating_add(bitmap_bytes)
                .saturating_add(bytes(output_rows, s.value_width_bytes));
            (
                s.rows as f64 * s.bitmap_predicate_cycles_per_row,
                traffic,
                bitmap_bytes,
                s.rows as f64 * s.select_cycles_per_row,
                output_rows as f64 * s.bitmap_emit_cycles_per_row,
            )
        }
        _ => unreachable!("strategies are internal constants"),
    };
    let memory_cycles = scan_cycles(s, memory_traffic_bytes);
    Estimate {
        strategy: strategy.into(),
        estimated_cycles: predicate_cycles + memory_cycles + materialization_cycles + output_cycles,
        input_bytes,
        memory_traffic_bytes,
        output_rows,
        bitmap_bytes,
        attribution: Attribution {
            predicate_cycles,
            memory_cycles,
            materialization_cycles,
            output_cycles,
        },
    }
}

fn combination(s: &Scenario) -> Option<Combination> {
    if s.predicate_selectivities.len() < 2 {
        return None;
    }
    let mut order: Vec<usize> = (0..s.predicate_selectivities.len()).collect();
    order.sort_by(|left, right| {
        s.predicate_selectivities[*left]
            .total_cmp(&s.predicate_selectivities[*right])
            .then(left.cmp(right))
    });
    let mut current = s.rows;
    let mut intermediate_rows = Vec::with_capacity(order.len());
    let mut cycles = 0.0;
    for index in &order {
        let next = rounded_rows(current, s.predicate_selectivities[*index]);
        cycles += current as f64 * s.select_cycles_per_row;
        current = next;
        intermediate_rows.push(current);
    }
    let output_bytes = bytes(current, s.value_width_bytes);
    cycles += scan_cycles(
        s,
        bytes(s.rows, s.value_width_bytes).saturating_add(output_bytes),
    );
    Some(Combination {
        predicate_order: order,
        intermediate_rows,
        estimated_cycles: cycles,
        strategy: "short_circuit_selective_first".into(),
    })
}

/// Estimate scalar, SIMD, bitmap, and conjunction strategies for a scenario.
///
/// # Errors
/// Returns an error when dimensions, costs, or selectivities are invalid.
pub fn plan(s: &Scenario) -> Result<Output, Error> {
    if s.rows == 0 {
        return Err(Error::Invalid("rows must be greater than zero"));
    }
    if s.value_width_bytes == 0 || s.cache_line_bytes == 0 {
        return Err(Error::Invalid(
            "value_width_bytes and cache_line_bytes must be greater than zero",
        ));
    }
    if s.batch_width == 0 {
        return Err(Error::Invalid("batch_width must be greater than zero"));
    }
    if !s.cache_residency.is_finite() || !(0.0..=1.0).contains(&s.cache_residency) {
        return Err(Error::Invalid(
            "cache_residency must be finite and between zero and one",
        ));
    }
    let nonnegative = [
        s.scalar_predicate_cycles,
        s.vector_predicate_cycles_per_lane,
        s.vector_batch_setup_cycles,
        s.bitmap_predicate_cycles_per_row,
        s.cycles_per_cache_line,
        s.scalar_emit_cycles,
        s.bitmap_emit_cycles_per_row,
        s.select_cycles_per_row,
    ];
    if nonnegative
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err(Error::Invalid("cycle costs must be finite and nonnegative"));
    }
    if s.selectivities.is_empty()
        || s.selectivities
            .iter()
            .chain(&s.predicate_selectivities)
            .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
    {
        return Err(Error::Invalid(
            "selectivities must contain finite values between zero and one",
        ));
    }
    let mut plans = Vec::with_capacity(s.selectivities.len());
    for selectivity in &s.selectivities {
        let mut estimates = vec![
            estimate(s, *selectivity, "scalar"),
            estimate(s, *selectivity, "simd"),
            estimate(s, *selectivity, "bitmap"),
        ];
        estimates.sort_by(|left, right| {
            left.estimated_cycles
                .total_cmp(&right.estimated_cycles)
                .then(left.strategy.cmp(&right.strategy))
        });
        let ranking = estimates.iter().map(|item| item.strategy.clone()).collect();
        plans.push(Plan {
            rows: s.rows,
            selectivity: *selectivity,
            estimated_output_rows: rounded_rows(s.rows, *selectivity),
            estimates,
            ranking,
            combination: combination(s),
        });
    }
    Ok(Output {
        assumptions: vec![
            "Values are densely packed; each strategy scans all input rows and the selected payload is written once.".into(),
            "Memory cost is cache-line count times cycles_per_cache_line, discounted by cache_residency * 0.75.".into(),
            "SIMD batches pay a fixed setup cost, with a scalar tail included in the per-lane estimate.".into(),
            "Bitmap storage is one bit per input row and is materialized for every input row, independent of selectivity.".into(),
            "Independent predicate selectivities combine multiplicatively; combination order is most selective first.".into(),
            "Cycle estimates omit branch misprediction, decompression, alignment, scheduling, and hardware-specific throughput effects.".into(),
        ], plans,
    })
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Plan {
        scenario: Scenario,
    },
    Sweep {
        scenario: Scenario,
        selectivities: Vec<f64>,
        batch_widths: Vec<u32>,
    },
}

/// Execute a plan or Cartesian selectivity and batch-width sweep.
///
/// # Errors
/// Returns an error when an input scenario or sweep axis is invalid.
pub fn run(request: Request) -> Result<Output, Error> {
    match request {
        Request::Plan { scenario } => plan(&scenario),
        Request::Sweep {
            mut scenario,
            selectivities,
            batch_widths,
        } => {
            if selectivities.is_empty() || batch_widths.is_empty() {
                return Err(Error::Invalid("sweep axes must not be empty"));
            }
            let mut plans =
                Vec::with_capacity(selectivities.len().saturating_mul(batch_widths.len()));
            for batch_width in batch_widths {
                scenario.batch_width = batch_width;
                scenario.selectivities.clone_from(&selectivities);
                plans.extend(plan(&scenario)?.plans);
            }
            Ok(Output {
                assumptions: plan(&scenario)?.assumptions,
                plans,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario() -> Scenario {
        Scenario {
            rows: 1_000_003,
            value_width_bytes: 8,
            selectivities: vec![0.01, 0.5],
            batch_width: 8,
            cache_line_bytes: 64,
            cache_residency: 0.25,
            scalar_predicate_cycles: 3.0,
            vector_predicate_cycles_per_lane: 0.45,
            vector_batch_setup_cycles: 8.0,
            bitmap_predicate_cycles_per_row: 0.65,
            cycles_per_cache_line: 4.0,
            scalar_emit_cycles: 1.2,
            bitmap_emit_cycles_per_row: 0.04,
            select_cycles_per_row: 0.08,
            predicate_selectivities: vec![0.8, 0.1, 0.5],
        }
    }
    #[test]
    fn bitmap_materialization_and_traffic_ignore_selectivity() {
        let output = plan(&scenario()).unwrap();
        let low = &output.plans[0].estimates;
        let high = &output.plans[1].estimates;
        let bitmap_low = low.iter().find(|item| item.strategy == "bitmap").unwrap();
        let bitmap_high = high.iter().find(|item| item.strategy == "bitmap").unwrap();
        assert_eq!(bitmap_low.bitmap_bytes, ceil_div(1_000_003, 8));
        assert_eq!(
            bitmap_low.memory_traffic_bytes - bytes(bitmap_low.output_rows, 8),
            bitmap_high.memory_traffic_bytes - bytes(bitmap_high.output_rows, 8)
        );
        assert!(bitmap_low.memory_traffic_bytes < bitmap_high.memory_traffic_bytes);
    }
    #[test]
    fn plan_ranks_costs_and_combination_cardinality_deterministically() {
        let first = plan(&scenario()).unwrap();
        let second = plan(&scenario()).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        for plan in first.plans {
            assert!(plan
                .estimates
                .windows(2)
                .all(|items| items[0].estimated_cycles <= items[1].estimated_cycles));
            let combination = plan.combination.unwrap();
            assert_eq!(combination.predicate_order, vec![1, 2, 0]);
            assert_eq!(combination.intermediate_rows, vec![100_000, 50_000, 40_000]);
        }
    }
    #[test]
    fn rejects_invalid_scenarios() {
        let mut invalid = scenario();
        invalid.cache_residency = 1.1;
        assert!(plan(&invalid).is_err());
        invalid = scenario();
        invalid.batch_width = 0;
        assert!(plan(&invalid).is_err());
    }
}
