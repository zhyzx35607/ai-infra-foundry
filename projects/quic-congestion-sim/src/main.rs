use quic_congestion_sim::{FlowSpec, Policy, Scenario};
use std::io::{BufRead, BufReader};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") if args.len() == 2 => {
            let scenario = read_jsonl(&args[1])?;
            println!("{}", serde_json::to_string(&scenario.simulate()?)?);
        }
        Some("generate") if args.len() == 2 => generate(args[1].parse()?)?,
        Some("benchmark") if args.len() == 1 || args.len() == 3 => {
            let seed = if args.len() == 3 { args[2].parse()? } else { 321 };
            for (name, bandwidth, rtt, loss, flows) in [
                ("wide_low_latency", 100.0, 20, 0, 2),
                ("narrow_high_latency", 10.0, 150, 0, 2),
                ("lossy", 50.0, 60, 10_000, 2),
                ("four_way_share", 20.0, 80, 500, 4),
            ] {
                let scenario = benchmark_scenario(seed, bandwidth, rtt, loss, flows);
                let mut value = serde_json::to_value(scenario.simulate()?)?;
                value["scenario"] = name.into();
                println!("{}", serde_json::to_string(&value)?);
            }
        }
        _ => return Err("usage: quic-congestion-sim run <scenario.jsonl> | generate <seed> | benchmark [ignored-label <seed>]".into()),
    }
    Ok(())
}

fn read_jsonl(path: &str) -> Result<Scenario, Box<dyn std::error::Error>> {
    let mut base: Option<serde_json::Value> = None;
    let mut flows = Vec::new();
    for (line_no, line) in BufReader::new(std::fs::File::open(path)?)
        .lines()
        .enumerate()
    {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        if value.get("id").is_some() {
            flows.push(
                serde_json::from_value::<FlowSpec>(value)
                    .map_err(|e| format!("line {}: {e}", line_no + 1))?,
            );
        } else if base.replace(value).is_some() {
            return Err("scenario header may appear only once".into());
        }
    }
    let mut header = base.ok_or("missing scenario header")?;
    header["flows"] = serde_json::to_value(flows)?;
    Ok(serde_json::from_value(header)?)
}

fn generate(seed: u64) -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "{}",
        serde_json::json!({"seed":seed,"duration_ms":5000,"bandwidth_mbps":25.0,"base_rtt_ms":50,"jitter_ms":8,"loss_ppm":1000,"ack_every":2,"ack_delay_ms":15,"queue_packets":80})
    );
    for (id, policy) in [(1, Policy::Reno), (2, Policy::Cubic)] {
        println!(
            "{}",
            serde_json::to_string(&FlowSpec {
                id,
                policy,
                start_ms: 0,
                max_bytes: None
            })?
        );
    }
    Ok(())
}

fn benchmark_scenario(seed: u64, bandwidth: f64, rtt: u64, loss: u32, count: u32) -> Scenario {
    Scenario {
        seed,
        duration_ms: 5000,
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
                start_ms: u64::from(id - 1) * 100,
                max_bytes: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_scenarios_cover_both_algorithms() {
        let scenario = benchmark_scenario(9, 10.0, 50, 0, 2);
        assert_eq!(scenario.flows[0].policy, Policy::Reno);
        assert_eq!(scenario.flows[1].policy, Policy::Cubic);
    }
}
