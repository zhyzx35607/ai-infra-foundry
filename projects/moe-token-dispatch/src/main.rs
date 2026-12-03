use std::collections::HashMap;
use std::error::Error;
use std::io::{Error as IoError, ErrorKind};
use std::time::Instant;

use moe_token_dispatch::{
    pack_routes, route_tokens, weighted_inverse_scatter, GateNormalization, OverflowPolicy,
    PackedBatch, Route, RouteError, RoutedBatch, RouterConfig,
};

const PACKING_LIMIT: usize = 256 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = arguments.first().map(String::as_str) else {
        print_usage();
        return Err(invalid_input("expected `verify` or `bench`"));
    };
    let options = parse_options(&arguments[1..])?;

    match command {
        "verify" => {
            validate_options(&options, &["--seed", "--cases"])?;
            let seed = parse_option(&options, "--seed", 46_u64)?;
            let cases = parse_option(&options, "--cases", 500_usize)?;
            verify(seed, cases)
        }
        "bench" => {
            validate_options(&options, &["--tokens", "--experts", "--top-k", "--width"])?;
            let tokens = parse_option(&options, "--tokens", 32_768_usize)?;
            let experts = parse_option(&options, "--experts", 64_usize)?;
            let top_k = parse_option(&options, "--top-k", 2_usize)?;
            let width = parse_option(&options, "--width", 128_usize)?;
            benchmark(tokens, experts, top_k, width)
        }
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        _ => {
            print_usage();
            Err(invalid_input("unknown command"))
        }
    }
}

fn parse_options(arguments: &[String]) -> Result<HashMap<String, String>, Box<dyn Error>> {
    let mut options = HashMap::new();
    let mut index = 0;
    while index < arguments.len() {
        let name = &arguments[index];
        if !name.starts_with("--") {
            return Err(invalid_input(&format!("unexpected argument {name}")));
        }
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| invalid_input(&format!("option {name} needs a value")))?;
        if options.insert(name.clone(), value.clone()).is_some() {
            return Err(invalid_input(&format!(
                "option {name} was provided more than once"
            )));
        }
        index += 2;
    }
    Ok(options)
}

fn validate_options(
    options: &HashMap<String, String>,
    allowed: &[&str],
) -> Result<(), Box<dyn Error>> {
    for name in options.keys() {
        if !allowed.contains(&name.as_str()) {
            return Err(invalid_input(&format!("unexpected option {name}")));
        }
    }
    Ok(())
}

fn parse_option<T>(
    options: &HashMap<String, String>,
    name: &str,
    default: T,
) -> Result<T, Box<dyn Error>>
where
    T: std::str::FromStr,
    T::Err: Error + 'static,
{
    options
        .get(name)
        .map(|value| value.parse::<T>().map_err(Into::into))
        .unwrap_or_else(|| Ok(default))
}

fn invalid_input(message: &str) -> Box<dyn Error> {
    Box::new(IoError::new(ErrorKind::InvalidInput, message.to_owned()))
}

fn print_usage() {
    eprintln!(
        "Usage:\n  moe-token-dispatch verify [--seed N] [--cases N]\n  moe-token-dispatch bench [--tokens N] [--experts N] [--top-k N] [--width N]"
    );
}

fn verify(seed: u64, cases: usize) -> Result<(), Box<dyn Error>> {
    let mut rng = SplitMix64::new(seed);
    let mut accepted_routes = 0_usize;
    let mut dropped_routes = 0_usize;
    let mut rejected_cases = 0_usize;

    let edge_cases = edge_cases();
    let edge_case_count = edge_cases.len();
    for (case_name, logits, token_count, config) in edge_cases {
        let result = verify_case(&logits, token_count, &config, &mut rng)
            .map_err(|error| invalid_input(&format!("edge case {case_name}: {error}")))?;
        accepted_routes += result.accepted_routes;
        dropped_routes += result.dropped_routes;
        rejected_cases += usize::from(result.rejected);
    }

    for case_index in 0..cases {
        let token_count = rng.range(33);
        let experts = 1 + rng.range(12);
        let top_k = 1 + rng.range(experts);
        let normalization = if case_index % 2 == 0 {
            GateNormalization::SelectedSoftmax
        } else {
            GateNormalization::FullSoftmax
        };
        let overflow_policy = if case_index % 3 == 0 {
            OverflowPolicy::Reject
        } else {
            OverflowPolicy::Drop
        };
        let mut logits = make_random_logits(token_count, experts, &mut rng);
        if case_index % 5 == 0 && experts > 1 {
            for token in 0..token_count {
                logits[token * experts] = 18.0;
                logits[token * experts + 1] = 17.0;
            }
        }

        let total_routes = token_count.saturating_mul(top_k);
        let capacities = (0..experts)
            .map(|expert| {
                if case_index % 4 == 0 && expert == 0 {
                    rng.range(total_routes.saturating_add(1))
                } else {
                    total_routes
                }
            })
            .collect();
        let config = RouterConfig {
            experts,
            top_k,
            capacities,
            normalization,
            overflow_policy,
        };
        let result = verify_case(&logits, token_count, &config, &mut rng)
            .map_err(|error| invalid_input(&format!("random case {case_index}: {error}")))?;
        accepted_routes += result.accepted_routes;
        dropped_routes += result.dropped_routes;
        rejected_cases += usize::from(result.rejected);
    }

    println!(
        "verified {} randomized cases and {} edge cases with exact route metadata; accepted_routes={accepted_routes} dropped_routes={dropped_routes} rejected_cases={rejected_cases}",
        cases,
        edge_case_count
    );
    Ok(())
}

#[derive(Clone, Copy)]
struct CaseResult {
    accepted_routes: usize,
    dropped_routes: usize,
    rejected: bool,
}

fn verify_case(
    logits: &[f32],
    token_count: usize,
    config: &RouterConfig,
    rng: &mut SplitMix64,
) -> Result<CaseResult, String> {
    let routed = route_tokens(logits, token_count, config);
    let reference_routed = reference_route(logits, token_count, config);
    match (routed, reference_routed) {
        (Err(actual), Err(expected)) if actual == expected => Ok(CaseResult {
            accepted_routes: 0,
            dropped_routes: 0,
            rejected: matches!(actual, RouteError::CapacityExceeded { .. }),
        }),
        (Err(actual), Err(expected)) => Err(format!(
            "router errors differ: actual {actual:?}, reference {expected:?}"
        )),
        (Err(actual), Ok(_)) => Err(format!(
            "optimized router rejected input accepted by reference: {actual}"
        )),
        (Ok(_), Err(expected)) => Err(format!(
            "reference router rejected input accepted by optimized router: {expected}"
        )),
        (Ok(actual), Ok(expected)) => {
            if !routed_batches_match(&actual, &expected) {
                return Err("routing metadata differs from reference".to_owned());
            }
            let packed = pack_routes(&actual, PACKING_LIMIT)
                .map_err(|error| format!("packing failed: {error}"))?;
            let reference_packed = reference_pack(&expected);
            if !packed_batches_match(&packed, &reference_packed) {
                return Err("packed route metadata differs from reference".to_owned());
            }

            let width = 1 + rng.range(8);
            let expert_outputs = make_values(packed.token_indices.len() * width, rng);
            let output = weighted_inverse_scatter(&packed, &expert_outputs, width)
                .map_err(|error| format!("inverse scatter failed: {error}"))?;
            let reference_output =
                reference_scatter(&expected, &reference_packed, &expert_outputs, width);
            if !outputs_match(&output, &reference_output) {
                return Err("inverse scatter output differs from reference".to_owned());
            }

            Ok(CaseResult {
                accepted_routes: actual.assignments.len(),
                dropped_routes: actual.dropped_routes,
                rejected: false,
            })
        }
    }
}

fn edge_cases() -> Vec<(&'static str, Vec<f32>, usize, RouterConfig)> {
    let skewed_config = RouterConfig {
        experts: 6,
        top_k: 2,
        capacities: vec![2, 3, 1, 0, 0, 0],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    let skewed_logits = vec![
        20.0, 10.0, 0.0, -1.0, -2.0, -3.0, 20.0, 10.0, 0.0, -1.0, -2.0, -3.0, 20.0, 10.0, 0.0,
        -1.0, -2.0, -3.0, 20.0, 10.0, 0.0, -1.0, -2.0, -3.0,
    ];
    let reject_config = RouterConfig {
        experts: 3,
        top_k: 1,
        capacities: vec![1, 1, 1],
        normalization: GateNormalization::FullSoftmax,
        overflow_policy: OverflowPolicy::Reject,
    };
    let reject_logits = vec![3.0, 2.0, 1.0, 4.0, 2.0, 0.0];
    let empty_config = RouterConfig {
        experts: 4,
        top_k: 2,
        capacities: vec![0, 0, 0, 0],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    let signed_zero_config = RouterConfig {
        experts: 2,
        top_k: 1,
        capacities: vec![1, 1],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    vec![
        ("skewed saturated drop", skewed_logits, 4, skewed_config),
        ("saturated reject", reject_logits, 2, reject_config),
        ("all routes dropped", vec![0.0; 12], 3, empty_config),
        ("signed zero tie", vec![-0.0, 0.0], 1, signed_zero_config),
        (
            "empty token batch",
            Vec::new(),
            0,
            RouterConfig {
                experts: 2,
                top_k: 1,
                capacities: vec![0, 0],
                normalization: GateNormalization::FullSoftmax,
                overflow_policy: OverflowPolicy::Drop,
            },
        ),
    ]
}

fn benchmark(
    token_count: usize,
    experts: usize,
    top_k: usize,
    width: usize,
) -> Result<(), Box<dyn Error>> {
    if experts == 0 || top_k == 0 || top_k > experts {
        return Err(invalid_input(
            "experts and top-k must satisfy 1 <= top-k <= experts",
        ));
    }
    let logit_count = token_count
        .checked_mul(experts)
        .ok_or_else(|| invalid_input("token-by-expert shape overflows usize"))?;
    let mut rng = SplitMix64::new(46);
    let mut logits = vec![-8.0; logit_count];
    if experts >= top_k {
        for token in 0..token_count {
            for rank in 0..top_k {
                let expert = rank;
                logits[token * experts + expert] = 20.0 - rank as f32;
            }
        }
    }
    let config = RouterConfig {
        experts,
        top_k,
        capacities: vec![token_count; experts],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    let expert_outputs = make_values(
        token_count
            .checked_mul(top_k)
            .and_then(|routes| routes.checked_mul(width))
            .ok_or_else(|| invalid_input("expert output shape overflows usize"))?,
        &mut rng,
    );

    let optimized_start = Instant::now();
    let routed = route_tokens(&logits, token_count, &config)?;
    let packed = pack_routes(&routed, usize::MAX)?;
    let output = weighted_inverse_scatter(&packed, &expert_outputs, width)?;
    let optimized_elapsed = optimized_start.elapsed();

    let reference_start = Instant::now();
    let reference_routed = reference_route(&logits, token_count, &config)?;
    let reference_packed = reference_pack(&reference_routed);
    let reference_output =
        reference_scatter(&reference_routed, &reference_packed, &expert_outputs, width);
    let reference_elapsed = reference_start.elapsed();

    if !routed_batches_match(&routed, &reference_routed)
        || !packed_batches_match(&packed, &reference_packed)
        || !outputs_match(&output, &reference_output)
    {
        return Err(invalid_input("benchmark result differs from reference"));
    }

    let route_count = packed.token_indices.len();
    let routes_per_second = |elapsed: std::time::Duration| {
        if elapsed.is_zero() {
            f64::INFINITY
        } else {
            route_count as f64 / elapsed.as_secs_f64()
        }
    };
    println!(
        "verified exact routing metadata and equivalent scatter for tokens={token_count} experts={experts} top_k={top_k} width={width} routes={route_count}"
    );
    println!(
        "optimized={:.3} ms ({:.0} accepted routes/s) reference={:.3} ms ({:.0} accepted routes/s) packed_allocation={} bytes",
        optimized_elapsed.as_secs_f64() * 1_000.0,
        routes_per_second(optimized_elapsed),
        reference_elapsed.as_secs_f64() * 1_000.0,
        routes_per_second(reference_elapsed),
        packed.allocation_bytes
    );
    Ok(())
}

fn reference_route(
    logits: &[f32],
    token_count: usize,
    config: &RouterConfig,
) -> Result<RoutedBatch, RouteError> {
    if config.experts == 0 {
        return Err(RouteError::InvalidConfig("experts must be nonzero"));
    }
    if config.top_k == 0 || config.top_k > config.experts {
        return Err(RouteError::InvalidConfig(
            "top_k must be between one and experts",
        ));
    }
    if config.capacities.len() != config.experts {
        return Err(RouteError::InvalidConfig(
            "capacity count must match experts",
        ));
    }
    let expected = token_count
        .checked_mul(config.experts)
        .ok_or(RouteError::ShapeOverflow)?;
    if logits.len() != expected {
        return Err(RouteError::ShapeMismatch {
            expected,
            actual: logits.len(),
        });
    }
    for (flat_index, logit) in logits.iter().enumerate() {
        if !logit.is_finite() {
            return Err(RouteError::NonFiniteLogit {
                token_index: flat_index / config.experts,
                expert_index: flat_index % config.experts,
            });
        }
    }

    let mut assignments = Vec::new();
    let mut counts_by_expert = vec![0; config.experts];
    let mut dropped_routes = 0;
    for token_index in 0..token_count {
        let row_start = token_index * config.experts;
        let row = &logits[row_start..row_start + config.experts];
        let mut ranking: Vec<usize> = (0..config.experts).collect();
        ranking.sort_by(|left, right| {
            let left_score = row[*left];
            let right_score = row[*right];
            let score_order = if left_score == right_score {
                std::cmp::Ordering::Equal
            } else {
                right_score.total_cmp(&left_score)
            };
            score_order.then_with(|| left.cmp(right))
        });
        let selected = &ranking[..config.top_k];
        let denominator_indices: Vec<usize> = match config.normalization {
            GateNormalization::SelectedSoftmax => selected.to_vec(),
            GateNormalization::FullSoftmax => (0..config.experts).collect(),
        };
        let max_logit = denominator_indices
            .iter()
            .map(|&expert| f64::from(row[expert]))
            .fold(f64::NEG_INFINITY, f64::max);
        let denominator = denominator_indices
            .iter()
            .map(|&expert| (f64::from(row[expert]) - max_logit).exp())
            .sum::<f64>();

        for &expert_index in selected {
            let weight = ((f64::from(row[expert_index]) - max_logit).exp() / denominator) as f32;
            if counts_by_expert[expert_index] >= config.capacities[expert_index] {
                match config.overflow_policy {
                    OverflowPolicy::Reject => {
                        return Err(RouteError::CapacityExceeded {
                            token_index,
                            expert_index,
                            capacity: config.capacities[expert_index],
                        });
                    }
                    OverflowPolicy::Drop => {
                        dropped_routes += 1;
                        continue;
                    }
                }
            }
            assignments.push(Route {
                token_index,
                expert_index,
                weight,
            });
            counts_by_expert[expert_index] += 1;
        }
    }

    Ok(RoutedBatch {
        token_count,
        expert_count: config.experts,
        top_k: config.top_k,
        assignments,
        counts_by_expert,
        dropped_routes,
        normalization: config.normalization,
        overflow_policy: config.overflow_policy,
    })
}

fn reference_pack(routed: &RoutedBatch) -> PackedBatch {
    let mut token_indices = Vec::with_capacity(routed.assignments.len());
    let mut route_weights = Vec::with_capacity(routed.assignments.len());
    let mut expert_offsets = Vec::with_capacity(routed.expert_count + 1);
    expert_offsets.push(0);
    for expert in 0..routed.expert_count {
        for route in &routed.assignments {
            if route.expert_index == expert {
                token_indices.push(route.token_index);
                route_weights.push(route.weight);
            }
        }
        expert_offsets.push(token_indices.len());
    }
    let allocation_bytes = token_indices.len()
        * (std::mem::size_of::<usize>() + std::mem::size_of::<f32>())
        + expert_offsets.len() * std::mem::size_of::<usize>()
        + routed.expert_count * std::mem::size_of::<usize>();
    PackedBatch {
        token_indices,
        route_weights,
        expert_offsets,
        expert_count: routed.expert_count,
        token_count: routed.token_count,
        allocation_bytes,
    }
}

fn reference_scatter(
    routed: &RoutedBatch,
    packed: &PackedBatch,
    expert_outputs: &[f32],
    width: usize,
) -> Vec<f32> {
    let mut slots_by_token = vec![Vec::new(); routed.token_count];
    for expert in 0..packed.expert_count {
        for slot in packed.expert_offsets[expert]..packed.expert_offsets[expert + 1] {
            slots_by_token[packed.token_indices[slot]].push((expert, slot));
        }
    }

    let mut output = vec![0.0_f64; routed.token_count * width];
    for (token_index, slots) in slots_by_token.iter_mut().enumerate() {
        slots.sort_unstable_by_key(|(expert, _)| *expert);
        for &(_, slot) in slots.iter() {
            let output_start = token_index * width;
            let expert_start = slot * width;
            let weight = f64::from(packed.route_weights[slot]);
            for column in 0..width {
                output[output_start + column] +=
                    f64::from(expert_outputs[expert_start + column]) * weight;
            }
        }
    }
    output.into_iter().map(|value| value as f32).collect()
}

fn routed_batches_match(actual: &RoutedBatch, expected: &RoutedBatch) -> bool {
    actual.token_count == expected.token_count
        && actual.expert_count == expected.expert_count
        && actual.top_k == expected.top_k
        && actual.counts_by_expert == expected.counts_by_expert
        && actual.dropped_routes == expected.dropped_routes
        && actual.normalization == expected.normalization
        && actual.overflow_policy == expected.overflow_policy
        && actual.assignments.len() == expected.assignments.len()
        && actual
            .assignments
            .iter()
            .zip(&expected.assignments)
            .all(|(left, right)| {
                left.token_index == right.token_index
                    && left.expert_index == right.expert_index
                    && left.weight.to_bits() == right.weight.to_bits()
            })
}

fn packed_batches_match(actual: &PackedBatch, expected: &PackedBatch) -> bool {
    actual.token_indices == expected.token_indices
        && actual.route_weights.len() == expected.route_weights.len()
        && actual
            .route_weights
            .iter()
            .zip(&expected.route_weights)
            .all(|(left, right)| left.to_bits() == right.to_bits())
        && actual.expert_offsets == expected.expert_offsets
        && actual.expert_count == expected.expert_count
        && actual.token_count == expected.token_count
        && actual.allocation_bytes == expected.allocation_bytes
}

fn outputs_match(actual: &[f32], expected: &[f32]) -> bool {
    actual.len() == expected.len()
        && actual.iter().zip(expected).all(|(left, right)| {
            left.is_finite()
                && right.is_finite()
                && (*left - *right).abs() <= 1.0e-6 * left.abs().max(right.abs()).max(1.0)
        })
}

fn make_random_logits(token_count: usize, experts: usize, rng: &mut SplitMix64) -> Vec<f32> {
    let mut logits = Vec::with_capacity(token_count.saturating_mul(experts));
    for _ in 0..token_count.saturating_mul(experts) {
        let quantized = rng.range(17) as i32 - 8;
        logits.push(quantized as f32 * 0.25);
    }
    logits
}

fn make_values(count: usize, rng: &mut SplitMix64) -> Vec<f32> {
    (0..count)
        .map(|_| (rng.range(2_001) as i32 - 1_000) as f32 / 1_000.0)
        .collect()
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next() % upper as u64) as usize
        }
    }
}
