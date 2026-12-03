use quic_congestion_sim::{FlowSpec, Policy, Scenario};
use serde_json::Value;
use std::error::Error;
use std::io::{self, BufRead, BufReader};

const DEFAULT_SEED: u64 = 321;
const DEFAULT_DURATION_MS: u64 = 5_000;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    run_args(&args)
}

fn run_args(args: &[String]) -> Result<(), Box<dyn Error>> {
    match args.first().map(String::as_str) {
        Some("run") if args.len() == 2 => {
            let scenario = read_jsonl(&args[1])?;
            println!("{}", serde_json::to_string(&scenario.simulate()?)?);
        }
        Some("generate") => {
            let seed = parse_seed(&args[1..])?;
            generate(seed)?;
        }
        Some("benchmark") => {
            let (seed, duration_ms) = parse_benchmark_options(&args[1..])?;
            for record in benchmark_records(seed, duration_ms)? {
                println!("{}", serde_json::to_string(&record)?);
            }
        }
        Some("help" | "--help" | "-h") if args.len() == 1 => print_usage(),
        _ => return Err(invalid_input(usage()).into()),
    }
    Ok(())
}

fn usage() -> &'static str {
    "usage: quic-congestion-sim run <scenario.jsonl> | generate [--seed N] | benchmark [--seed N] [--duration-ms N]"
}

fn print_usage() {
    println!("{}", usage());
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn parse_seed(args: &[String]) -> Result<u64, Box<dyn Error>> {
    match args {
        [] => Ok(DEFAULT_SEED),
        [flag, seed] if flag == "--seed" => Ok(seed.parse()?),
        _ => Err(invalid_input("generate accepts only --seed N").into()),
    }
}

fn parse_benchmark_options(args: &[String]) -> Result<(u64, u64), Box<dyn Error>> {
    let mut seed = DEFAULT_SEED;
    let mut duration_ms = DEFAULT_DURATION_MS;
    let mut index = 0;
    while index < args.len() {
        let value = args
            .get(index + 1)
            .ok_or_else(|| invalid_input("benchmark options require a value"))?;
        match args[index].as_str() {
            "--seed" => seed = value.parse()?,
            "--duration-ms" => duration_ms = value.parse()?,
            _ => {
                return Err(
                    invalid_input(format!("unknown benchmark option {}", args[index])).into(),
                )
            }
        }
        index += 2;
    }
    if duration_ms == 0 {
        return Err(invalid_input("benchmark duration must be positive").into());
    }
    Ok((seed, duration_ms))
}

fn read_jsonl(path: &str) -> Result<Scenario, Box<dyn Error>> {
    parse_jsonl(BufReader::new(std::fs::File::open(path)?))
}

fn parse_jsonl<R: BufRead>(reader: R) -> Result<Scenario, Box<dyn Error>> {
    let mut header: Option<Value> = None;
    let mut flows = Vec::new();
    for (line_no, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(&line)
            .map_err(|error| invalid_input(format!("line {}: {error}", line_no + 1)))?;
        if !value.is_object() {
            return Err(invalid_input(format!(
                "line {}: each JSONL record must be an object",
                line_no + 1
            ))
            .into());
        }
        if header.is_none() && value.get("id").is_some() {
            return Err(invalid_input("scenario header must be the first JSONL record").into());
        }
        if value.get("id").is_some() {
            flows.push(
                serde_json::from_value::<FlowSpec>(value)
                    .map_err(|error| invalid_input(format!("line {}: {error}", line_no + 1)))?,
            );
        } else if header.is_none() {
            header = Some(value);
        } else {
            return Err(invalid_input("scenario header may appear only once").into());
        }
    }
    let mut header = header.ok_or_else(|| invalid_input("missing scenario header"))?;
    header["flows"] = serde_json::to_value(flows)?;
    let scenario: Scenario = serde_json::from_value(header)?;
    scenario.validate()?;
    Ok(scenario)
}

fn generate(seed: u64) -> Result<(), Box<dyn Error>> {
    let header = serde_json::json!({
        "seed": seed,
        "duration_ms": DEFAULT_DURATION_MS,
        "bandwidth_mbps": 25.0,
        "base_rtt_ms": 50,
        "jitter_ms": 8,
        "loss_ppm": 1_000,
        "ack_every": 2,
        "ack_delay_ms": 15,
        "queue_packets": 80
    });
    println!("{}", serde_json::to_string(&header)?);
    for (id, policy) in [(1, Policy::Reno), (2, Policy::Cubic)] {
        println!(
            "{}",
            serde_json::to_string(&FlowSpec {
                id,
                policy,
                start_ms: 0,
                max_bytes: None,
            })?
        );
    }
    Ok(())
}

fn benchmark_records(seed: u64, duration_ms: u64) -> Result<Vec<Value>, Box<dyn Error>> {
    benchmark_scenarios(seed, duration_ms)
        .into_iter()
        .map(|(name, scenario)| {
            let mut value = serde_json::to_value(scenario.simulate()?)?;
            value["scenario"] = Value::String(name.to_owned());
            value["scenario_parameters"] = serde_json::json!({
                "duration_ms": scenario.duration_ms,
                "bandwidth_mbps": scenario.bandwidth_mbps,
                "base_rtt_ms": scenario.base_rtt_ms,
                "jitter_ms": scenario.jitter_ms,
                "loss_ppm": scenario.loss_ppm,
                "ack_every": scenario.ack_every,
                "ack_delay_ms": scenario.ack_delay_ms,
                "queue_packets": scenario.queue_packets,
                "flow_count": scenario.flows.len()
            });
            Ok(value)
        })
        .collect()
}

fn benchmark_scenarios(seed: u64, duration_ms: u64) -> Vec<(&'static str, Scenario)> {
    [
        ("high_bandwidth_low_latency", 100.0, 20, 0, 2),
        ("low_bandwidth_low_latency", 10.0, 20, 0, 2),
        ("high_latency", 50.0, 150, 0, 2),
        ("random_loss", 50.0, 60, 10_000, 2),
        ("four_flow_bottleneck_share", 20.0, 80, 500, 4),
    ]
    .into_iter()
    .map(|(name, bandwidth, rtt, loss, count)| {
        let scenario = Scenario {
            seed,
            duration_ms,
            bandwidth_mbps: bandwidth,
            base_rtt_ms: rtt,
            jitter_ms: 5,
            loss_ppm: loss,
            ack_every: 2,
            ack_delay_ms: 15,
            queue_packets: 100,
            flows: (1..=count)
                .map(|id| FlowSpec {
                    id,
                    policy: if id % 2 == 1 {
                        Policy::Reno
                    } else {
                        Policy::Cubic
                    },
                    start_ms: 0,
                    max_bytes: None,
                })
                .collect(),
        };
        (name, scenario)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn jsonl_loader_builds_a_valid_scenario_with_both_policies() {
        let input = concat!(
            "{\"seed\":4,\"duration_ms\":100,\"bandwidth_mbps\":10.0,\"base_rtt_ms\":20}\n",
            "{\"id\":1,\"policy\":\"reno\"}\n",
            "{\"id\":2,\"policy\":\"cubic\"}\n"
        );
        let scenario = parse_jsonl(Cursor::new(input)).unwrap();
        assert_eq!(scenario.flows.len(), 2);
        assert_eq!(scenario.flows[0].policy, Policy::Reno);
        assert_eq!(scenario.flows[1].policy, Policy::Cubic);
    }

    #[test]
    fn benchmark_output_is_deterministic_and_covers_both_policies() {
        let first = benchmark_records(17, 250).unwrap();
        let second = benchmark_records(17, 250).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 5);
        assert!(first.iter().all(|record| {
            record["schema_version"] == 1
                && record["flows"].as_object().is_some_and(|flows| {
                    flows.values().any(|flow| flow["policy"] == "reno")
                        && flows.values().any(|flow| flow["policy"] == "cubic")
                })
        }));
    }
}
