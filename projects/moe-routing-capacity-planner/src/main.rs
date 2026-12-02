use moe_routing_capacity_planner::{
    generate_workload, simulate, OverflowPolicy, RoutingPolicy, SimulationConfig, WorkloadConfig,
};
use serde::Serialize;
use std::{env, error::Error};

#[derive(Serialize)]
struct SweepRow<'a> {
    workload: &'a WorkloadConfig,
    capacity_factor: f64,
    routing_policy: RoutingPolicy,
    overflow_policy: OverflowPolicy,
    metrics: moe_routing_capacity_planner::Metrics,
}

fn usage() -> &'static str {
    "Usage: moe-routing-capacity-planner [--tokens N] [--experts N] [--top-k K] [--seed N] [--skew F] [--burstiness F] [--capacity-factors F,F,...] [--policies token-choice,expert-choice] [--overflow drop|reroute]\n\
Defaults: 4096 tokens, 8 experts, top-k 2, seed 1, skew 0.5, burstiness 0.25, factors 1.0,1.25,1.5, policies token-choice,expert-choice, overflow drop."
}

fn parse<T: std::str::FromStr>(value: Option<&String>, flag: &str) -> Result<T, Box<dyn Error>>
where
    T::Err: Error + 'static,
{
    value
        .ok_or_else(|| format!("missing value for {flag}"))?
        .parse()
        .map_err(Into::into)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{}", usage());
        return Ok(());
    }

    let mut workload = WorkloadConfig {
        tokens: 4096,
        experts: 8,
        top_k: 2,
        seed: 1,
        skew: 0.5,
        burstiness: 0.25,
    };
    let mut factors = vec![1.0, 1.25, 1.5];
    let mut policies = vec![RoutingPolicy::TokenChoice, RoutingPolicy::ExpertChoice];
    let mut overflow = OverflowPolicy::Drop;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        index += 1;
        let value = args.get(index);
        match flag {
            "--tokens" => workload.tokens = parse(value, flag)?,
            "--experts" => workload.experts = parse(value, flag)?,
            "--top-k" => workload.top_k = parse(value, flag)?,
            "--seed" => workload.seed = parse(value, flag)?,
            "--skew" => workload.skew = parse(value, flag)?,
            "--burstiness" => workload.burstiness = parse(value, flag)?,
            "--capacity-factors" => {
                factors = value
                    .ok_or_else(|| format!("missing value for {flag}"))?
                    .split(',')
                    .map(str::parse::<f64>)
                    .collect::<Result<Vec<_>, _>>()?;
                if factors.is_empty() {
                    return Err("at least one capacity factor is required".into());
                }
            }
            "--policies" => {
                policies = value
                    .ok_or_else(|| format!("missing value for {flag}"))?
                    .split(',')
                    .map(|policy| match policy {
                        "token-choice" => Ok(RoutingPolicy::TokenChoice),
                        "expert-choice" => Ok(RoutingPolicy::ExpertChoice),
                        _ => Err(format!("unknown routing policy: {policy}")),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if policies.is_empty() {
                    return Err("at least one routing policy is required".into());
                }
            }
            "--overflow" => {
                overflow = match value.map(String::as_str) {
                    Some("drop") => OverflowPolicy::Drop,
                    Some("reroute") => OverflowPolicy::Reroute,
                    Some(other) => return Err(format!("unknown overflow policy: {other}").into()),
                    None => return Err(format!("missing value for {flag}").into()),
                }
            }
            _ => return Err(format!("unknown argument: {flag}\n{}", usage()).into()),
        }
        index += 1;
    }

    let tokens = generate_workload(&workload)?;
    let mut rows = Vec::new();
    for &capacity_factor in &factors {
        for &routing_policy in &policies {
            let config = SimulationConfig {
                experts: workload.experts,
                top_k: workload.top_k,
                capacity_factor,
                routing_policy,
                overflow_policy: overflow,
            };
            let metrics = simulate(&tokens, &config)?;
            rows.push(SweepRow {
                workload: &workload,
                capacity_factor,
                routing_policy,
                overflow_policy: overflow,
                metrics,
            });
        }
    }
    println!("{}", serde_json::to_string_pretty(&rows)?);
    Ok(())
}
