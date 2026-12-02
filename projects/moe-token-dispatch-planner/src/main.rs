use moe_token_dispatch_planner::{simulate, Input, OverflowPolicy, TokenRoute};
use serde::Serialize;
use std::env;
use std::fs;
use std::io::{self, Read};

#[derive(Serialize)]
struct ScenarioResult {
    placement: String,
    capacity_factor: f64,
    report: moe_token_dispatch_planner::Report,
}

#[derive(Serialize)]
struct Comparison {
    schema_version: u32,
    scenarios: Vec<ScenarioResult>,
    ranking: Vec<usize>,
}

#[derive(Default)]
struct Options {
    input: Option<String>,
    generate: bool,
    tokens: usize,
    experts: usize,
    ranks: usize,
    top_k: usize,
    seed: u64,
    capacity_factor: f64,
    capacity_factors: Vec<f64>,
    placements: Vec<String>,
    hidden_size_bytes: u64,
    policy: String,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let options = parse_args()?;
    let input = if options.generate {
        generated_input(&options)?
    } else {
        const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
        let mut text = String::new();
        if let Some(path) = options.input.as_deref() {
            let metadata = fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?;
            if metadata.len() > MAX_INPUT_BYTES {
                return Err("bounded input error: JSON input exceeds 16777216 bytes".into());
            }
            text = fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        } else {
            io::Read::take(io::stdin(), MAX_INPUT_BYTES + 1)
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read stdin: {e}"))?;
            if text.len() as u64 > MAX_INPUT_BYTES {
                return Err("bounded input error: JSON input exceeds 16777216 bytes".into());
            }
        }
        serde_json::from_str::<Input>(&text).map_err(|e| format!("invalid input JSON: {e}"))?
    };
    let factors = if options.capacity_factors.is_empty() {
        vec![input.capacity_factor]
    } else {
        options.capacity_factors.clone()
    };
    let placements = if options.placements.is_empty() {
        vec!["configured".to_string()]
    } else {
        options.placements.clone()
    };
    let baseline = input;
    let mut scenarios = Vec::new();
    for placement in placements {
        for &factor in &factors {
            let mut scenario_input = baseline.clone();
            scenario_input.capacity_factor = factor;
            if placement != "configured" {
                scenario_input.expert_ranks =
                    placement_for(&placement, scenario_input.experts, scenario_input.ranks)?;
            }
            let report = simulate(&scenario_input)?;
            scenarios.push(ScenarioResult {
                placement: placement.clone(),
                capacity_factor: factor,
                report,
            });
        }
    }
    scenarios.sort_by(|a, b| {
        a.placement
            .cmp(&b.placement)
            .then_with(|| a.capacity_factor.total_cmp(&b.capacity_factor))
    });
    let mut ranking: Vec<usize> = (0..scenarios.len()).collect();
    ranking.sort_by(|&a, &b| {
        let ma = &scenarios[a].report.metrics;
        let mb = &scenarios[b].report.metrics;
        ma.dropped_assignments
            .cmp(&mb.dropped_assignments)
            .then_with(|| ma.all_to_all_bytes.cmp(&mb.all_to_all_bytes))
            .then_with(|| scenarios[a].placement.cmp(&scenarios[b].placement))
            .then_with(|| scenarios[a].capacity_factor.total_cmp(&scenarios[b].capacity_factor))
    });
    let output = Comparison {
        schema_version: 1,
        scenarios,
        ranking,
    };
    println!("{}", serde_json::to_string(&output).map_err(|e| e.to_string())?);
    Ok(())
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        experts: 8,
        ranks: 2,
        top_k: 2,
        tokens: 64,
        seed: 42,
        capacity_factor: 1.0,
        capacity_factors: Vec::new(),
        placements: Vec::new(),
        hidden_size_bytes: 4096,
        policy: "drop".into(),
        ..Options::default()
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let key = args[i].as_str();
        if key == "--help" || key == "-h" {
            print_help();
            std::process::exit(0);
        }
        if key == "--generate" {
            o.generate = true;
            i += 1;
            continue;
        }
        i += 1;
        let value = args.get(i).ok_or_else(|| format!("missing value for {key}"))?;
        match key {
            "--input" => o.input = Some(value.clone()),
            "--tokens" => o.tokens = parse(value, key)?,
            "--experts" => o.experts = parse(value, key)?,
            "--ranks" => o.ranks = parse(value, key)?,
            "--top-k" => o.top_k = parse(value, key)?,
            "--seed" => o.seed = parse(value, key)?,
            "--capacity-factor" => o.capacity_factor = parse(value, key)?,
            "--capacity-factors" => o.capacity_factors = parse_csv(value, key)?,
            "--placements" => {
                o.placements = value.split(',').map(str::to_owned).collect();
            }
            "--hidden-size-bytes" => o.hidden_size_bytes = parse(value, key)?,
            "--policy" => o.policy = value.clone(),
            _ => return Err(format!("unknown option {key}")),
        }
        i += 1;
    }
    Ok(o)
}

fn parse<T: std::str::FromStr>(s: &str, name: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("invalid value for {name}: {s}"))
}

fn parse_csv<T: std::str::FromStr>(s: &str, name: &str) -> Result<Vec<T>, String> {
    if s.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    s.split(',').map(|v| parse(v, name)).collect()
}

fn generated_input(o: &Options) -> Result<Input, String> {
    if o.tokens > 100_000 {
        return Err("bounded input error: tokens exceeds maximum of 100000".into());
    }
    if o.experts > 4096 {
        return Err("bounded input error: experts exceeds maximum of 4096".into());
    }
    if o.ranks == 0 || o.experts == 0 {
        return Err("ranks and experts must be positive".into());
    }
    let expert_ranks = placement_for("identity", o.experts, o.ranks)?;
    let mut state = o.seed;
    let mut tokens = Vec::with_capacity(o.tokens);
    for _ in 0..o.tokens {
        let mut order: Vec<usize> = (0..o.experts).collect();
        for end in (1..order.len()).rev() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            order.swap(end, (state as usize) % (end + 1));
        }
        tokens.push(TokenRoute {
            source_rank: (next(&mut state) as usize) % o.ranks,
            expert_order: order,
        });
    }
    let overflow_policy = match o.policy.as_str() {
        "drop" => OverflowPolicy::Drop,
        "reroute" => OverflowPolicy::Reroute,
        "overflow" => OverflowPolicy::Overflow,
        _ => return Err("policy must be drop, reroute, or overflow".into()),
    };
    Ok(Input {
        tokens,
        experts: o.experts,
        ranks: o.ranks,
        top_k: o.top_k,
        capacity_factor: o.capacity_factor,
        hidden_size_bytes: o.hidden_size_bytes,
        expert_ranks,
        overflow_policy,
    })
}

fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    *state
}

fn placement_for(name: &str, experts: usize, ranks: usize) -> Result<Vec<usize>, String> {
    if ranks == 0 {
        return Err("ranks must be positive".into());
    }
    match name {
        "configured" | "identity" => Ok((0..experts).map(|e| e % ranks).collect()),
        "reverse" => Ok((0..experts).map(|e| (experts - 1 - e) % ranks).collect()),
        "clustered" => {
            let per_rank = experts.div_ceil(ranks);
            Ok((0..experts).map(|e| (e / per_rank).min(ranks - 1)).collect())
        }
        _ => Err(format!("unknown placement {name}; use identity, reverse, or clustered")),
    }
}

fn print_help() {
    println!("MoE token dispatch planner\n\nRead Input JSON from stdin or --input FILE; --generate creates a seeded trace.\nSweep with --capacity-factors 0.75,1,1.25 and --placements identity,reverse,clustered.\nGeneration: --generate --tokens N --experts N --ranks N --top-k N --seed N\n--policy drop|reroute|overflow --hidden-size-bytes N");
}
