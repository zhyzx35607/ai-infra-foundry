use cpu_moe_dispatch::{
    execute_mlp, route_and_pack, DenseLayer, DispatchError, MlpExpert, OverflowPolicy,
    RoutingConfig, RoutingPlan,
};
use std::time::Instant;

const ATOL: f32 = 1.0e-4;
const RTOL: f32 = 2.0e-4;
const EXPERTS: usize = 8;

#[derive(Clone, Copy)]
struct Options {
    seed: u64,
    cases: usize,
    bench: bool,
    json: bool,
}

struct Case {
    logits: Vec<Vec<f32>>,
    inputs: Vec<Vec<f32>>,
    experts: Vec<MlpExpert>,
    scalar_experts: Vec<ScalarExpert>,
    config: RoutingConfig,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Route {
    token: usize,
    expert: usize,
    rank: usize,
    logit: f32,
    weight: f64,
}

struct ScalarLayer {
    input_dim: usize,
    output_dim: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

struct ScalarExpert {
    first: ScalarLayer,
    second: ScalarLayer,
}

struct ReferencePlan {
    capacity: usize,
    top_k: usize,
    routes: Vec<Route>,
    rejected: Vec<(usize, usize, usize, f32)>,
    offsets: Vec<usize>,
    inverse: Vec<Vec<usize>>,
}

struct Counters {
    completed_cases: usize,
    expected_capacity_errors: usize,
    total_tokens: usize,
    accepted_routes: usize,
    rejected_routes: usize,
    expert_distribution: Vec<usize>,
    total_temporary_bytes: usize,
    max_temporary_bytes: usize,
    max_abs_error: f32,
}

struct BenchmarkMetrics {
    sparse_seconds: f64,
    scalar_seconds: f64,
    sparse_tokens_per_second: f64,
    scalar_tokens_per_second: f64,
}

fn main() {
    let options = match parse_args() {
        Ok(Some(options)) => options,
        Ok(None) => return,
        Err(message) => {
            eprintln!("{message}\n\nRun `cpu-moe-dispatch verify --help` for usage.");
            std::process::exit(2);
        }
    };

    match verify(options) {
        Ok((counters, elapsed_seconds, benchmark_metrics)) => {
            let ok = counters.completed_cases + counters.expected_capacity_errors == options.cases;
            if options.json {
                print_json(
                    options,
                    &counters,
                    elapsed_seconds,
                    benchmark_metrics.as_ref(),
                    ok,
                );
            } else {
                print_human(
                    options,
                    &counters,
                    elapsed_seconds,
                    benchmark_metrics.as_ref(),
                    ok,
                );
            }
            if !ok {
                std::process::exit(1);
            }
        }
        Err(message) => {
            if options.json {
                println!(
                    "{{\"ok\":false,\"seed\":{},\"cases\":{},\"error\":\"{}\"}}",
                    options.seed,
                    options.cases,
                    json_escape(&message)
                );
            } else {
                eprintln!("verification failed: {message}");
            }
            std::process::exit(1);
        }
    }
}

fn parse_args() -> Result<Option<Options>, String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "--help" || command == "-h" || command == "help" {
        print!("{}", usage());
        return Ok(None);
    }
    if command != "verify" {
        return Err(format!("unknown command `{command}`"));
    }

    let mut options = Options {
        seed: 45,
        cases: 300,
        bench: false,
        json: false,
    };
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--seed" => {
                options.seed = args
                    .next()
                    .ok_or_else(|| "--seed requires an unsigned integer".to_owned())?
                    .parse()
                    .map_err(|_| "--seed requires an unsigned integer".to_owned())?;
            }
            "--cases" => {
                options.cases = args
                    .next()
                    .ok_or_else(|| "--cases requires a positive integer".to_owned())?
                    .parse()
                    .map_err(|_| "--cases requires a positive integer".to_owned())?;
                if options.cases == 0 {
                    return Err("--cases must be greater than zero".to_owned());
                }
            }
            "--bench" => options.bench = true,
            "--json" => options.json = true,
            "--help" | "-h" => {
                print!("{}", usage());
                return Ok(None);
            }
            _ => return Err(format!("unknown argument `{argument}`")),
        }
    }
    Ok(Some(options))
}

fn usage() -> String {
    "Usage: cpu-moe-dispatch verify [--seed N] [--cases N] [--bench] [--json]\n\n\
Runs deterministic sparse-routing cases against an independent scalar reference.\n\
Defaults: --seed 45 --cases 300.\n"
        .to_owned()
}

fn verify(options: Options) -> Result<(Counters, f64, Option<BenchmarkMetrics>), String> {
    let mut rng = Rng::new(options.seed);
    let mut cases = Vec::with_capacity(options.cases);
    for index in 0..options.cases {
        cases.push(make_case(index, &mut rng)?);
    }
    let verification_start = Instant::now();

    let mut counters = Counters {
        completed_cases: 0,
        expected_capacity_errors: 0,
        total_tokens: 0,
        accepted_routes: 0,
        rejected_routes: 0,
        expert_distribution: vec![0; EXPERTS],
        total_temporary_bytes: 0,
        max_temporary_bytes: 0,
        max_abs_error: 0.0,
    };

    for (case_index, case) in cases.iter().enumerate() {
        counters.total_tokens += case.logits.len();
        let expected = scalar_plan(&case.logits, EXPERTS, case.config)?;
        let plan = match route_and_pack(&case.logits, EXPERTS, case.config) {
            Ok(plan) => plan,
            Err(error) if expected.is_none() => {
                check_expected_capacity_error(
                    error,
                    &case.logits,
                    case.config,
                    expected_capacity(
                        case.logits.len(),
                        case.config.top_k,
                        EXPERTS,
                        case.config.capacity_factor,
                    ),
                )?;
                counters.expected_capacity_errors += 1;
                counters.rejected_routes += overflowing_route_count(
                    &case.logits,
                    case.config.top_k,
                    expected_capacity(
                        case.logits.len(),
                        case.config.top_k,
                        EXPERTS,
                        case.config.capacity_factor,
                    ),
                );
                continue;
            }
            Err(error) => {
                return Err(format!(
                    "case {case_index}: dispatcher returned unexpected error: {error}"
                ));
            }
        };
        let expected = expected.ok_or_else(|| {
            format!("case {case_index}: dispatcher accepted an overflowing Error-policy case")
        })?;

        compare_plan(case_index, &plan, &expected, &case.logits)?;
        let execution = execute_mlp(&plan, &case.inputs, &case.experts)
            .map_err(|error| format!("case {case_index}: MLP execution failed: {error}"))?;
        let reference = scalar_execute(&expected, &case.inputs, &case.scalar_experts)?;
        compare_outputs(
            case_index,
            &execution.outputs,
            &reference,
            &mut counters.max_abs_error,
        )?;

        counters.completed_cases += 1;
        counters.accepted_routes += plan.packed_routes.len();
        counters.rejected_routes += plan.rejected_routes.len();
        counters.total_temporary_bytes += execution.temporary_bytes;
        counters.max_temporary_bytes = counters.max_temporary_bytes.max(execution.temporary_bytes);
        for route in &plan.packed_routes {
            counters.expert_distribution[route.expert_index] += 1;
        }
    }

    let benchmark = if options.bench {
        Some(benchmark(&cases)?)
    } else {
        None
    };
    let elapsed_seconds = verification_start.elapsed().as_secs_f64();
    Ok((counters, elapsed_seconds, benchmark))
}

fn make_case(index: usize, rng: &mut Rng) -> Result<Case, String> {
    let token_count = if index.is_multiple_of(19) {
        0
    } else {
        1 + rng.usize(24)
    };
    let input_dim = 1 + rng.usize(8);
    let hidden_dim = 1 + rng.usize(10);
    let output_dim = 1 + rng.usize(6);
    let top_k = 1 + rng.usize(EXPERTS);
    let factors = [0.0_f32, 0.35, 0.65, 0.9, 1.0, 1.4, 2.0];
    let capacity_factor = factors[index % factors.len()];
    let policies = [
        OverflowPolicy::DropByTokenOrder,
        OverflowPolicy::KeepHighestWeight,
        OverflowPolicy::RerouteToNextBest,
        OverflowPolicy::Error,
    ];
    let policy = policies[index % policies.len()];

    let logits = (0..token_count)
        .map(|_| (0..EXPERTS).map(|_| rng.f32(-3.0, 3.0)).collect())
        .collect();
    let inputs = (0..token_count)
        .map(|_| (0..input_dim).map(|_| rng.f32(-1.0, 1.0)).collect())
        .collect();
    let mut experts = Vec::with_capacity(EXPERTS);
    let mut scalar_experts = Vec::with_capacity(EXPERTS);
    for _ in 0..EXPERTS {
        let first_weights: Vec<f32> = (0..input_dim * hidden_dim)
            .map(|_| rng.f32(-0.18, 0.18))
            .collect();
        let first_bias: Vec<f32> = (0..hidden_dim).map(|_| rng.f32(-0.08, 0.08)).collect();
        let first = DenseLayer::new(
            input_dim,
            hidden_dim,
            first_weights.clone(),
            first_bias.clone(),
        )
        .map_err(|error| format!("could not create generated first layer: {error}"))?;
        let second_weights: Vec<f32> = (0..hidden_dim * output_dim)
            .map(|_| rng.f32(-0.18, 0.18))
            .collect();
        let second_bias: Vec<f32> = (0..output_dim).map(|_| rng.f32(-0.08, 0.08)).collect();
        let second = DenseLayer::new(
            hidden_dim,
            output_dim,
            second_weights.clone(),
            second_bias.clone(),
        )
        .map_err(|error| format!("could not create generated second layer: {error}"))?;
        let expert = MlpExpert::new(first, second)
            .map_err(|error| format!("could not create generated MLP expert: {error}"))?;
        experts.push(expert);
        scalar_experts.push(ScalarExpert {
            first: ScalarLayer {
                input_dim,
                output_dim: hidden_dim,
                weights: first_weights,
                bias: first_bias,
            },
            second: ScalarLayer {
                input_dim: hidden_dim,
                output_dim,
                weights: second_weights,
                bias: second_bias,
            },
        });
    }

    Ok(Case {
        logits,
        inputs,
        experts,
        scalar_experts,
        config: RoutingConfig {
            top_k,
            capacity_factor,
            overflow_policy: policy,
        },
    })
}

fn scalar_plan(
    logits: &[Vec<f32>],
    expert_count: usize,
    config: RoutingConfig,
) -> Result<Option<ReferencePlan>, String> {
    let token_count = logits.len();
    let capacity = expected_capacity(
        token_count,
        config.top_k,
        expert_count,
        config.capacity_factor,
    );
    let mut candidates: Vec<(Route, f64)> = Vec::with_capacity(token_count * config.top_k);
    for (token, token_logits) in logits.iter().enumerate() {
        let mut ranking: Vec<usize> = (0..expert_count).collect();
        ranking.sort_by(|&left, &right| rank_cmp(token_logits, left, right));
        let selected = &ranking[..config.top_k];
        let max = selected
            .iter()
            .map(|&expert| token_logits[expert] as f64)
            .fold(f64::NEG_INFINITY, f64::max);
        let exps: Vec<f64> = selected
            .iter()
            .map(|&expert| (token_logits[expert] as f64 - max).exp())
            .collect();
        let denominator: f64 = exps.iter().sum();
        for (rank, &expert) in selected.iter().enumerate() {
            candidates.push((
                Route {
                    token,
                    expert,
                    rank,
                    logit: token_logits[expert],
                    weight: 0.0,
                },
                exps[rank] / denominator,
            ));
        }
    }

    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    match config.overflow_policy {
        OverflowPolicy::DropByTokenOrder => {
            let mut loads = vec![0usize; expert_count];
            for (route, _) in candidates {
                if loads[route.expert] < capacity {
                    loads[route.expert] += 1;
                    accepted.push(route);
                } else {
                    rejected.push((route.token, route.expert, route.rank, route.logit));
                }
            }
        }
        OverflowPolicy::KeepHighestWeight => {
            for expert in 0..expert_count {
                let mut expert_routes: Vec<(Route, f64)> = candidates
                    .iter()
                    .copied()
                    .filter(|(route, _)| route.expert == expert)
                    .collect();
                expert_routes.sort_by(|left, right| {
                    right
                        .1
                        .total_cmp(&left.1)
                        .then_with(|| left.0.token.cmp(&right.0.token))
                        .then_with(|| left.0.rank.cmp(&right.0.rank))
                });
                accepted.extend(expert_routes.iter().take(capacity).map(|(route, _)| *route));
                rejected.extend(
                    expert_routes
                        .iter()
                        .skip(capacity)
                        .map(|(route, _)| (route.token, route.expert, route.rank, route.logit)),
                );
            }
        }
        OverflowPolicy::Error => {
            let mut loads = vec![0usize; expert_count];
            for (route, _) in &candidates {
                loads[route.expert] += 1;
            }
            if loads.iter().any(|&load| load > capacity) {
                return Ok(None);
            }
            accepted = candidates.into_iter().map(|(route, _)| route).collect();
        }
        OverflowPolicy::RerouteToNextBest => {
            let mut loads = vec![0usize; expert_count];
            let mut initial_rejected = Vec::new();
            for (token, token_logits) in logits.iter().enumerate() {
                let mut ranking: Vec<usize> = (0..expert_count).collect();
                ranking.sort_by(|&left, &right| rank_cmp(token_logits, left, right));
                let mut accepted_for_token = 0;
                for (rank, &expert) in ranking.iter().enumerate() {
                    if accepted_for_token == config.top_k {
                        break;
                    }
                    if loads[expert] < capacity {
                        loads[expert] += 1;
                        accepted_for_token += 1;
                        accepted.push(Route {
                            token,
                            expert,
                            rank,
                            logit: token_logits[expert],
                            weight: 0.0,
                        });
                    } else if rank < config.top_k {
                        initial_rejected.push((token, expert, rank, token_logits[expert]));
                    }
                }
            }
            rejected = initial_rejected;
        }
    }

    let mut per_token: Vec<Vec<usize>> = vec![Vec::new(); token_count];
    for (index, route) in accepted.iter().enumerate() {
        per_token[route.token].push(index);
    }
    for token_routes in &per_token {
        if token_routes.is_empty() {
            continue;
        }
        let max = token_routes
            .iter()
            .map(|&index| accepted[index].logit as f64)
            .fold(f64::NEG_INFINITY, f64::max);
        let denominator: f64 = token_routes
            .iter()
            .map(|&index| (accepted[index].logit as f64 - max).exp())
            .sum();
        for &index in token_routes {
            accepted[index].weight = (accepted[index].logit as f64 - max).exp() / denominator;
        }
    }

    accepted.sort_by_key(|route| (route.expert, route.token, route.rank));
    rejected.sort_by_key(|route| (route.0, route.2, route.1));
    let mut offsets = vec![0; expert_count + 1];
    for route in &accepted {
        offsets[route.expert + 1] += 1;
    }
    for expert in 0..expert_count {
        offsets[expert + 1] += offsets[expert];
    }
    let mut inverse = vec![Vec::new(); token_count];
    for (index, route) in accepted.iter().enumerate() {
        inverse[route.token].push(index);
    }
    for route_indices in &mut inverse {
        route_indices.sort_by_key(|&index| accepted[index].rank);
    }

    Ok(Some(ReferencePlan {
        capacity,
        top_k: config.top_k,
        routes: accepted,
        rejected,
        offsets,
        inverse,
    }))
}

fn expected_capacity(tokens: usize, top_k: usize, experts: usize, factor: f32) -> usize {
    ((factor as f64) * (tokens as f64 * top_k as f64) / experts as f64).ceil() as usize
}

fn rank_cmp(scores: &[f32], left: usize, right: usize) -> std::cmp::Ordering {
    if scores[left] == scores[right] {
        left.cmp(&right)
    } else {
        scores[right].total_cmp(&scores[left])
    }
}

fn overflowing_route_count(logits: &[Vec<f32>], top_k: usize, capacity: usize) -> usize {
    let mut loads = [0usize; EXPERTS];
    for token_logits in logits {
        let mut ranking: Vec<usize> = (0..EXPERTS).collect();
        ranking.sort_by(|&left, &right| rank_cmp(token_logits, left, right));
        for &expert in ranking.iter().take(top_k) {
            loads[expert] += 1;
        }
    }
    loads
        .iter()
        .map(|&load| load.saturating_sub(capacity))
        .sum()
}

fn check_expected_capacity_error(
    error: DispatchError,
    logits: &[Vec<f32>],
    config: RoutingConfig,
    capacity: usize,
) -> Result<(), String> {
    let mut loads = [0usize; EXPERTS];
    for token_logits in logits {
        let mut ranking: Vec<usize> = (0..EXPERTS).collect();
        ranking.sort_by(|&left, &right| rank_cmp(token_logits, left, right));
        for &expert in ranking.iter().take(config.top_k) {
            loads[expert] += 1;
        }
    }
    let expected_error = loads
        .iter()
        .enumerate()
        .find(|(_, load)| **load > capacity)
        .map(|(expert_index, &observed)| (expert_index, observed));
    match (error, expected_error) {
        (
            DispatchError::CapacityExceeded {
                expert_index,
                observed,
                capacity: actual_capacity,
            },
            Some((expected_expert, expected_observed)),
        ) if expert_index == expected_expert
            && observed == expected_observed
            && actual_capacity == capacity =>
        {
            Ok(())
        }
        (other, _) => Err(format!(
            "Error-policy outcome differs from scalar capacity check: got {other}; case had {} tokens and top_k {}",
            logits.len(),
            config.top_k
        )),
    }
}

fn compare_plan(
    case_index: usize,
    actual: &RoutingPlan,
    expected: &ReferencePlan,
    logits: &[Vec<f32>],
) -> Result<(), String> {
    if actual.token_count != logits.len()
        || actual.expert_count != EXPERTS
        || actual.top_k != expected.top_k
        || actual.capacity_per_expert != expected.capacity
    {
        return Err(format!(
            "case {case_index}: plan dimensions/capacity differ from reference"
        ));
    }
    if actual.expert_offsets != expected.offsets {
        return Err(format!(
            "case {case_index}: expert prefix sums differ from reference"
        ));
    }
    if actual.inverse_routes.len() != logits.len() {
        return Err(format!(
            "case {case_index}: inverse metadata token count differs from reference"
        ));
    }
    if actual.packed_routes.len() != expected.routes.len() {
        return Err(format!(
            "case {case_index}: accepted route count differs from reference"
        ));
    }
    let mut actual_keys = Vec::with_capacity(actual.packed_routes.len());
    for (route_index, route) in actual.packed_routes.iter().enumerate() {
        if route.expert_index >= EXPERTS
            || route.token_index >= logits.len()
            || route.expert_index + 1 >= actual.expert_offsets.len()
            || route_index < actual.expert_offsets[route.expert_index]
            || route_index >= actual.expert_offsets[route.expert_index + 1]
        {
            return Err(format!(
                "case {case_index}: packed route is outside its expert prefix range"
            ));
        }
        if actual.expert_offsets[route.expert_index + 1] - actual.expert_offsets[route.expert_index]
            > actual.capacity_per_expert
        {
            return Err(format!("case {case_index}: expert capacity was exceeded"));
        }
        actual_keys.push((route.token_index, route.expert_index, route.top_k_rank));
    }
    let mut expected_keys: Vec<_> = expected
        .routes
        .iter()
        .map(|route| (route.token, route.expert, route.rank))
        .collect();
    actual_keys.sort_unstable();
    expected_keys.sort_unstable();
    if actual_keys != expected_keys {
        return Err(format!(
            "case {case_index}: accepted route identities differ from scalar reference"
        ));
    }

    let mut seen = vec![0_u8; actual.packed_routes.len()];
    let mut inverse_keys = Vec::new();
    for (token, route_indices) in actual.inverse_routes.iter().enumerate() {
        let mut prior_rank = None;
        for &route_index in route_indices {
            let route = actual.packed_routes.get(route_index).ok_or_else(|| {
                format!("case {case_index}: inverse route index is out of bounds")
            })?;
            if route.token_index != token || seen[route_index] != 0 {
                return Err(format!(
                    "case {case_index}: inverse metadata duplicates or misidentifies a route"
                ));
            }
            if prior_rank.is_some_and(|rank| rank > route.top_k_rank) {
                return Err(format!(
                    "case {case_index}: inverse routes are not in rank order"
                ));
            }
            prior_rank = Some(route.top_k_rank);
            seen[route_index] = 1;
            inverse_keys.push((route.token_index, route.expert_index, route.top_k_rank));
        }
        let mut actual_token_keys: Vec<_> = route_indices
            .iter()
            .map(|&index| {
                let route = &actual.packed_routes[index];
                (route.token_index, route.expert_index, route.top_k_rank)
            })
            .collect();
        let mut expected_token_keys: Vec<_> = expected.inverse[token]
            .iter()
            .map(|&index| {
                let route = &expected.routes[index];
                (route.token, route.expert, route.rank)
            })
            .collect();
        actual_token_keys.sort_unstable();
        expected_token_keys.sort_unstable();
        if actual_token_keys != expected_token_keys {
            return Err(format!(
                "case {case_index}: per-token inverse identities differ from scalar reference"
            ));
        }
    }
    if actual.inverse_routes.len() != logits.len() || seen.iter().any(|&count| count != 1) {
        return Err(format!(
            "case {case_index}: inverse metadata lost or duplicated an accepted route"
        ));
    }
    let mut packed_keys = actual_keys;
    inverse_keys.sort_unstable();
    packed_keys.sort_unstable();
    if inverse_keys != packed_keys {
        return Err(format!(
            "case {case_index}: inverse metadata identities do not match packed routes"
        ));
    }

    let mut actual_rejected: Vec<_> = actual
        .rejected_routes
        .iter()
        .map(|route| (route.token_index, route.expert_index, route.top_k_rank))
        .collect();
    let mut expected_rejected: Vec<_> = expected
        .rejected
        .iter()
        .map(|route| (route.0, route.1, route.2))
        .collect();
    actual_rejected.sort_unstable();
    expected_rejected.sort_unstable();
    if actual_rejected != expected_rejected {
        return Err(format!(
            "case {case_index}: rejected route identities differ from scalar reference"
        ));
    }

    let mut actual_by_key: Vec<_> = actual
        .packed_routes
        .iter()
        .map(|route| {
            (
                (route.token_index, route.expert_index, route.top_k_rank),
                route.weight,
            )
        })
        .collect();
    let mut expected_by_key: Vec<_> = expected
        .routes
        .iter()
        .map(|route| ((route.token, route.expert, route.rank), route.weight))
        .collect();
    actual_by_key.sort_by_key(|entry| entry.0);
    expected_by_key.sort_by_key(|entry| entry.0);
    for (actual, expected) in actual_by_key.iter().zip(&expected_by_key) {
        if actual.0 != expected.0 || !within_tolerance_f64(actual.1 as f64, expected.1) {
            return Err(format!(
                "case {case_index}: accepted route weights differ from scalar reference"
            ));
        }
    }

    if actual.packed_routes.len() + actual.rejected_routes.len() != logits.len() * actual.top_k
        && actual
            .packed_routes
            .iter()
            .all(|route| route.top_k_rank < actual.top_k)
    {
        return Err(format!(
            "case {case_index}: initial candidate routes were lost or duplicated"
        ));
    }
    for (token, token_logits) in logits.iter().enumerate() {
        let mut ranking: Vec<usize> = (0..EXPERTS).collect();
        ranking.sort_by(|&left, &right| rank_cmp(token_logits, left, right));
        for (rank, &expert) in ranking.iter().take(actual.top_k).enumerate() {
            let key = (token, expert, rank);
            let accepted = actual
                .packed_routes
                .iter()
                .any(|route| (route.token_index, route.expert_index, route.top_k_rank) == key);
            let rejected = actual
                .rejected_routes
                .iter()
                .any(|route| (route.token_index, route.expert_index, route.top_k_rank) == key);
            if accepted == rejected {
                return Err(format!(
                    "case {case_index}: original top-k candidate has no unique accept/reject outcome"
                ));
            }
        }
    }
    Ok(())
}

fn scalar_execute(
    plan: &ReferencePlan,
    inputs: &[Vec<f32>],
    experts: &[ScalarExpert],
) -> Result<Vec<Vec<f32>>, String> {
    let output_dim = experts
        .first()
        .ok_or_else(|| "generated experts unexpectedly empty".to_owned())?
        .second
        .output_dim;
    let mut outputs = vec![vec![0.0; output_dim]; inputs.len()];
    for route in &plan.routes {
        let expert = &experts[route.expert];
        let hidden = scalar_dense(&expert.first, &inputs[route.token], true);
        let output = scalar_dense(&expert.second, &hidden, false);
        for (destination, value) in outputs[route.token].iter_mut().zip(output) {
            *destination += route.weight as f32 * value;
        }
    }
    Ok(outputs)
}

fn scalar_dense(layer: &ScalarLayer, input: &[f32], relu: bool) -> Vec<f32> {
    let mut output = vec![0.0; layer.output_dim];
    for (row, value) in output.iter_mut().enumerate() {
        let mut sum = layer.bias[row];
        for (column, input_value) in input.iter().enumerate() {
            sum += layer.weights[row * layer.input_dim + column] * input_value;
        }
        *value = if relu { sum.max(0.0) } else { sum };
    }
    output
}

fn compare_outputs(
    case_index: usize,
    actual: &[Vec<f32>],
    expected: &[Vec<f32>],
    max_abs_error: &mut f32,
) -> Result<(), String> {
    if actual.len() != expected.len() {
        return Err(format!("case {case_index}: output token count changed"));
    }
    for (token, (actual_row, expected_row)) in actual.iter().zip(expected).enumerate() {
        if actual_row.len() != expected_row.len() {
            return Err(format!(
                "case {case_index}: token {token} output width changed"
            ));
        }
        for (column, (&actual_value, &expected_value)) in
            actual_row.iter().zip(expected_row).enumerate()
        {
            let abs_error = (actual_value - expected_value).abs();
            *max_abs_error = max_abs_error.max(abs_error);
            if !within_tolerance(actual_value, expected_value) {
                return Err(format!(
                    "case {case_index}: output[{token}][{column}]={actual_value} differs from scalar reference {expected_value} (abs error {abs_error})"
                ));
            }
        }
    }
    Ok(())
}

fn within_tolerance(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() <= ATOL + RTOL * expected.abs()
}

fn within_tolerance_f64(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= ATOL as f64 + RTOL as f64 * expected.abs()
}

fn benchmark(cases: &[Case]) -> Result<BenchmarkMetrics, String> {
    let mut runnable = Vec::new();
    let mut total_tokens = 0usize;
    for (case_index, case) in cases.iter().enumerate() {
        if let Some(reference) = scalar_plan(&case.logits, EXPERTS, case.config)? {
            total_tokens += case.logits.len();
            runnable.push((case_index, case, reference));
        }
    }
    let rounds = if total_tokens == 0 {
        1
    } else {
        20_000_usize.div_ceil(total_tokens).clamp(1, 100)
    };

    let sparse_start = Instant::now();
    for _ in 0..rounds {
        for (case_index, case, _) in &runnable {
            let plan = route_and_pack(&case.logits, EXPERTS, case.config).map_err(|error| {
                format!("benchmark case {case_index}: sparse routing failed: {error}")
            })?;
            let execution = execute_mlp(&plan, &case.inputs, &case.experts).map_err(|error| {
                format!("benchmark case {case_index}: sparse MLP execution failed: {error}")
            })?;
            std::hint::black_box(execution.outputs);
        }
    }
    let sparse_seconds = sparse_start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);

    let scalar_start = Instant::now();
    for _ in 0..rounds {
        for (_, case, _) in &runnable {
            let reference = scalar_plan(&case.logits, EXPERTS, case.config)?.ok_or_else(|| {
                "scalar benchmark unexpectedly rejected a runnable case".to_owned()
            })?;
            std::hint::black_box(scalar_execute(
                &reference,
                &case.inputs,
                &case.scalar_experts,
            )?);
        }
    }
    let scalar_seconds = scalar_start.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
    let processed_tokens = total_tokens as f64 * rounds as f64;
    Ok(BenchmarkMetrics {
        sparse_seconds,
        scalar_seconds,
        sparse_tokens_per_second: processed_tokens / sparse_seconds,
        scalar_tokens_per_second: processed_tokens / scalar_seconds,
    })
}

fn print_json(
    options: Options,
    counters: &Counters,
    elapsed_seconds: f64,
    benchmark: Option<&BenchmarkMetrics>,
    ok: bool,
) {
    let distribution = counters
        .expert_distribution
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let benchmark_json = benchmark
        .map(|metrics| {
            format!(
                "{{\"sparse_seconds\":{:.6},\"scalar_reference_seconds\":{:.6},\"sparse_tokens_per_second\":{:.3},\"scalar_reference_tokens_per_second\":{:.3},\"speedup\":{:.4}}}",
                metrics.sparse_seconds,
                metrics.scalar_seconds,
                metrics.sparse_tokens_per_second,
                metrics.scalar_tokens_per_second,
                metrics.scalar_seconds / metrics.sparse_seconds
            )
        })
        .unwrap_or_else(|| "null".to_owned());
    println!(
        "{{\"ok\":{ok},\"seed\":{},\"cases\":{},\"verified_cases\":{},\"expected_capacity_errors\":{},\"verification_seconds\":{:.6},\"tokens\":{},\"accepted_routes\":{},\"rejected_routes\":{},\"expert_route_distribution\":[{}],\"temporary_bytes_total\":{},\"temporary_bytes_max\":{},\"temporary_bytes_definition\":\"route-major packed-input and expert-output scratch; token outputs excluded\",\"max_absolute_error\":{:.8e},\"tolerance\":{{\"atol\":{:.8e},\"rtol\":{:.8e}}},\"benchmark\":{}}}",
        options.seed,
        options.cases,
        counters.completed_cases,
        counters.expected_capacity_errors,
        elapsed_seconds,
        counters.total_tokens,
        counters.accepted_routes,
        counters.rejected_routes,
        distribution,
        counters.total_temporary_bytes,
        counters.max_temporary_bytes,
        counters.max_abs_error,
        ATOL,
        RTOL,
        benchmark_json
    );
}

fn print_human(
    options: Options,
    counters: &Counters,
    elapsed_seconds: f64,
    benchmark: Option<&BenchmarkMetrics>,
    ok: bool,
) {
    println!("verification: {}", if ok { "PASS" } else { "FAIL" });
    println!(
        "seed={} cases={} verified={} expected_capacity_errors={} tokens={}",
        options.seed,
        options.cases,
        counters.completed_cases,
        counters.expected_capacity_errors,
        counters.total_tokens
    );
    println!(
        "routes: accepted={} rejected={} per_expert={:?}",
        counters.accepted_routes, counters.rejected_routes, counters.expert_distribution
    );
    println!(
        "temporary bytes: total={} max={} (packed input + expert output scratch; token outputs excluded) | max abs error={:.3e} (atol={:.1e}, rtol={:.1e})",
        counters.total_temporary_bytes,
        counters.max_temporary_bytes,
        counters.max_abs_error,
        ATOL,
        RTOL
    );
    println!("verification time: {elapsed_seconds:.3}s");
    if let Some(metrics) = benchmark {
        println!(
            "benchmark: sparse={:.2} tokens/s ({:.3}s), scalar_reference={:.2} tokens/s ({:.3}s), speedup={:.3}x",
            metrics.sparse_tokens_per_second,
            metrics.sparse_seconds,
            metrics.scalar_tokens_per_second,
            metrics.scalar_seconds,
            metrics.scalar_seconds / metrics.sparse_seconds
        );
    }
}

fn json_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() % upper as u64) as usize
        }
    }

    fn f32(&mut self, minimum: f32, maximum: f32) -> f32 {
        let unit = (self.next_u64() >> 40) as f32 / (1_u32 << 24) as f32;
        minimum + (maximum - minimum) * unit
    }
}
