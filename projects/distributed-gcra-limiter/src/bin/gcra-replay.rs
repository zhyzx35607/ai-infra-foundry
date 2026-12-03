use distributed_gcra_limiter::simulator::{self, Config, Request, Routing};
use distributed_gcra_limiter::{evaluate, evaluate_hierarchy_for_key, Limit, Policy, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Input {
    version: u8,
    key: String,
    timestamp_ns: i64,
    #[serde(default = "one")]
    cost: i64,
    #[serde(default)]
    limits: Option<Vec<InputLimit>>,
}

#[derive(Deserialize)]
struct InputLimit {
    key: String,
    rate_per_second: i64,
    burst: i64,
}

fn one() -> i64 {
    1
}

#[derive(Serialize)]
struct DecisionOutput<'a> {
    #[serde(rename = "type")]
    row_type: &'static str,
    version: u8,
    request_index: usize,
    key: &'a str,
    timestamp_ns: i64,
    shard: Option<usize>,
    allowed: bool,
    reason: &'static str,
    limiting_key: Option<String>,
    retry_after_ns: i64,
    state_tat_ns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_tats_ns: Option<BTreeMap<String, Option<i64>>>,
    divergent: Option<bool>,
    shard_admissions: Option<usize>,
    shard_disagreements: Option<usize>,
}

#[derive(Serialize)]
struct SingleMetrics {
    #[serde(rename = "type")]
    row_type: &'static str,
    requests: usize,
    admitted: usize,
    rejected: usize,
}

#[derive(Serialize)]
struct SimulationOutput<'a> {
    #[serde(rename = "type")]
    row_type: &'static str,
    version: u8,
    request_index: usize,
    key: &'a str,
    timestamp_ns: i64,
    shard: usize,
    allowed: bool,
    reason: &'static str,
    retry_after_ns: i64,
    state_tat_ns: Option<i64>,
    divergent: bool,
    shard_admissions: usize,
    shard_disagreements: usize,
}

#[derive(Serialize)]
struct SimulationMetrics<'a> {
    #[serde(rename = "type")]
    row_type: &'static str,
    routing: &'a str,
    shards: usize,
    requests: usize,
    admitted: usize,
    rejected: usize,
    divergent_requests: usize,
    shard_decision_disagreements: usize,
    total_shard_admissions: usize,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("single") if args.len() == 4 => {
            replay_single(parse_policy(&args[2], &args[3])?)?;
        }
        Some("simulate") if (8..=9).contains(&args.len()) => {
            replay_simulation(&args)?;
        }
        _ if args.len() == 3 => {
            // Preserve the original `RATE BURST` invocation.
            replay_single(parse_policy(&args[1], &args[2])?)?;
        }
        _ => {
            return Err("usage: gcra-replay single RATE BURST < requests.jsonl\n       gcra-replay simulate RATE BURST SHARDS DELAY_NS MAX_SKEW_NS by-key|round-robin [OFFSETS_CSV] < requests.jsonl".into());
        }
    }
    Ok(())
}

fn parse_policy(rate: &str, burst: &str) -> Result<Policy, Box<dyn std::error::Error>> {
    Ok(Policy {
        rate_per_second: rate.parse()?,
        burst: burst.parse()?,
    })
}

fn replay_single(policy: Policy) -> Result<(), Box<dyn std::error::Error>> {
    evaluate(policy, &State::default(), 0, 1)?;
    let mut states = BTreeMap::<String, State>::new();
    let mut requests = 0;
    let mut admitted = 0;
    let stdin = io::stdin();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input = parse_input(&line, line_number + 1)?;
        requests += 1;
        let (allowed, reason, limiting_key, retry_after_ns, state_tat_ns, state_tats_ns) =
            if let Some(limits) = input.limits.as_ref() {
                let limits = limits
                    .iter()
                    .map(|limit| Limit {
                        key: &limit.key,
                        policy: Policy {
                            rate_per_second: limit.rate_per_second,
                            burst: limit.burst,
                        },
                    })
                    .collect::<Vec<_>>();
                let decision = evaluate_hierarchy_for_key(
                    &input.key,
                    &limits,
                    &mut states,
                    input.timestamp_ns,
                    input.cost,
                )?;
                (
                    decision.allowed,
                    decision.reason,
                    decision.limiting_key,
                    decision.retry_after_ns,
                    None,
                    Some(
                        limits
                            .iter()
                            .filter(|limit| is_applicable(limit.key, &input.key))
                            .map(|limit| {
                                (
                                    limit.key.to_owned(),
                                    states.get(limit.key).and_then(|state| state.tat_ns),
                                )
                            })
                            .collect(),
                    ),
                )
            } else {
                let state = states.get(&input.key).copied().unwrap_or_default();
                let decision = evaluate(policy, &state, input.timestamp_ns, input.cost)?;
                if decision.allowed {
                    states.insert(input.key.clone(), decision.state);
                    admitted += 1;
                }
                (
                    decision.allowed,
                    if decision.allowed {
                        "admitted"
                    } else {
                        "rate_limit_exceeded"
                    },
                    (!decision.allowed).then(|| input.key.clone()),
                    decision.retry_after_ns,
                    decision.state.tat_ns,
                    None,
                )
            };
        if input.limits.is_some() && allowed {
            admitted += 1;
        }
        println!(
            "{}",
            serde_json::to_string(&DecisionOutput {
                row_type: "decision",
                version: 1,
                request_index: requests - 1,
                key: &input.key,
                timestamp_ns: input.timestamp_ns,
                shard: None,
                allowed,
                reason,
                limiting_key,
                retry_after_ns,
                state_tat_ns,
                state_tats_ns,
                divergent: None,
                shard_admissions: None,
                shard_disagreements: None,
            })?
        );
    }
    println!(
        "{}",
        serde_json::to_string(&SingleMetrics {
            row_type: "metrics",
            requests,
            admitted,
            rejected: requests - admitted,
        })?
    );
    Ok(())
}

fn is_applicable(limit_key: &str, request_key: &str) -> bool {
    request_key == limit_key
        || request_key
            .strip_prefix(limit_key)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn replay_simulation(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let policy = parse_policy(&args[2], &args[3])?;
    evaluate(policy, &State::default(), 0, 1)?;
    let shards: usize = args[4].parse()?;
    let replication_delay_ns: i64 = args[5].parse()?;
    let max_clock_skew_ns: i64 = args[6].parse()?;
    let routing = match args[7].as_str() {
        "by-key" => Routing::ByKey,
        "round-robin" => Routing::RoundRobin,
        _ => return Err("routing must be `by-key` or `round-robin`".into()),
    };
    let clock_offsets_ns = args
        .get(8)
        .map(|csv| {
            if csv.is_empty() || csv == "-" {
                return Ok(Vec::new());
            }
            csv.split(',')
                .map(str::parse)
                .collect::<Result<Vec<i64>, _>>()
        })
        .transpose()?
        .unwrap_or_default();

    let stdin = io::stdin();
    let mut requests = Vec::new();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input = parse_input(&line, line_number + 1)?;
        if input.limits.is_some() {
            return Err(format!(
                "line {}: per-request hierarchical policies are only supported in single mode",
                line_number + 1
            )
            .into());
        }
        requests.push(Request {
            key: input.key,
            timestamp_ns: input.timestamp_ns,
            cost: input.cost,
        });
    }
    let replay = simulator::replay(
        policy,
        &Config {
            shards,
            replication_delay_ns,
            max_clock_skew_ns,
            clock_offsets_ns,
            routing,
        },
        &requests,
    )?;
    for (request, row) in requests.iter().zip(&replay.rows) {
        println!(
            "{}",
            serde_json::to_string(&SimulationOutput {
                row_type: "decision",
                version: 1,
                request_index: row.request_index,
                key: &request.key,
                timestamp_ns: request.timestamp_ns,
                shard: row.shard,
                allowed: row.allowed,
                reason: row.reason,
                retry_after_ns: row.retry_after_ns,
                state_tat_ns: row.state_tat_ns,
                divergent: row.divergent,
                shard_admissions: row.shard_admissions,
                shard_disagreements: row.shard_disagreements,
            })?
        );
    }
    println!(
        "{}",
        serde_json::to_string(&SimulationMetrics {
            row_type: "metrics",
            routing: match routing {
                Routing::ByKey => "by-key",
                Routing::RoundRobin => "round-robin",
            },
            shards,
            requests: replay.metrics.requests,
            admitted: replay.metrics.admitted,
            rejected: replay.metrics.rejected,
            divergent_requests: replay.metrics.divergent_requests,
            shard_decision_disagreements: replay.metrics.shard_decision_disagreements,
            total_shard_admissions: replay.metrics.total_shard_admissions,
        })?
    );
    Ok(())
}

fn parse_input(line: &str, line_number: usize) -> Result<Input, Box<dyn std::error::Error>> {
    let input: Input = serde_json::from_str(line)
        .map_err(|error| format!("line {line_number}: invalid JSON input: {error}"))?;
    if input.version != 1 || input.key.is_empty() {
        return Err(format!("line {line_number}: expected version 1 and non-empty key").into());
    }
    Ok(input)
}
