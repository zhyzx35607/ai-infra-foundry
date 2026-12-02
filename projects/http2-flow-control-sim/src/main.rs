use http2_flow_control_sim::{
    built_in_scenarios, Action, ReceiverPolicy, Scheduler, SenderPolicy, Workload,
};
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("scenario") if args.len() == 2 => {
            let scenarios = built_in_scenarios();
            let workload = scenarios.get(args[1].as_str()).ok_or("unknown scenario")?;
            print_report(workload.simulate()?);
        }
        Some("run") if args.len() == 2 => {
            let workload = read_jsonl(&args[1])?;
            print_report(workload.simulate()?);
        }
        Some("sweep") if args.len() == 1 => run_sweep()?,
        _ => return Err("usage: http2-flow-control-sim scenario <competing|starvation> | run <workload.jsonl> | sweep".into()),
    }
    Ok(())
}

fn read_jsonl(path: &str) -> Result<Workload, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut connection_window = None;
    let mut stream_window = None;
    let mut chunk_size = None;
    let mut starvation_after = 0;
    let mut seed = 0;
    let mut sender_policy = SenderPolicy::default();
    let mut receiver_policy = ReceiverPolicy::default();
    let mut scheduler = Scheduler::default();
    let mut actions = Vec::new();
    for (line_number, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        if value.get("type").is_some() {
            actions.push(
                serde_json::from_value::<Action>(value)
                    .map_err(|error| format!("line {}: {error}", line_number + 1))?,
            );
        } else {
            connection_window = value
                .get("connection_window")
                .and_then(|v| v.as_i64())
                .or(connection_window);
            stream_window = value
                .get("stream_window")
                .and_then(|v| v.as_i64())
                .or(stream_window);
            chunk_size = value
                .get("chunk_size")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .or(chunk_size);
            starvation_after = value
                .get("starvation_after")
                .and_then(|v| v.as_u64())
                .unwrap_or(starvation_after);
            seed = value.get("seed").and_then(|v| v.as_u64()).unwrap_or(seed);
            if let Some(policy) = value.get("sender_policy") {
                sender_policy = serde_json::from_value(policy.clone())?;
            }
            if let Some(policy) = value.get("receiver_policy") {
                receiver_policy = serde_json::from_value(policy.clone())?;
            }
            if let Some(policy) = value.get("scheduler") {
                scheduler = serde_json::from_value(policy.clone())?;
            }
        }
    }
    Ok(Workload {
        connection_window: connection_window.unwrap_or(65_535),
        stream_window: stream_window.unwrap_or(65_535),
        chunk_size: chunk_size.unwrap_or(16_384),
        starvation_after,
        seed,
        sender_policy,
        receiver_policy,
        scheduler,
        actions,
    })
}

fn print_report(report: http2_flow_control_sim::Report) {
    for event in &report.events {
        println!(
            "{}",
            serde_json::to_string(event).expect("event is serializable")
        );
    }
    println!(
        "{}",
        serde_json::to_string(&report).expect("report is serializable")
    );
}

fn run_sweep() -> Result<(), Box<dyn std::error::Error>> {
    println!("connection_window,stream_window,bytes_sent,utilization,starvation");
    for connection_window in [4_000, 8_000, 16_000, 32_000] {
        for stream_window in [2_000, 4_000, 8_000, 16_000] {
            let workload = Workload {
                connection_window,
                stream_window,
                chunk_size: 2_000,
                starvation_after: 20,
                seed: 0,
                sender_policy: SenderPolicy::default(),
                receiver_policy: ReceiverPolicy::default(),
                scheduler: Scheduler::default(),
                actions: vec![
                    Action::AddStream {
                        stream_id: 1,
                        bytes: 24_000,
                        at: 0,
                    },
                    Action::AddStream {
                        stream_id: 3,
                        bytes: 24_000,
                        at: 0,
                    },
                    Action::Consume {
                        stream_id: 1,
                        bytes: stream_window as u32,
                        at: 5,
                    },
                    Action::Consume {
                        stream_id: 3,
                        bytes: stream_window as u32,
                        at: 10,
                    },
                ],
            };
            let report = workload.simulate()?;
            println!(
                "{connection_window},{stream_window},{},{:.6},{}",
                report.bytes_sent, report.utilization, report.starvation_detected
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_jsonl_header_and_actions() {
        let path = std::env::temp_dir().join(format!("flow-workload-{}.jsonl", std::process::id()));
        std::fs::write(&path, "{\"connection_window\":12,\"stream_window\":9,\"chunk_size\":3}\n{\"type\":\"add_stream\",\"stream_id\":1,\"bytes\":4}\n").unwrap();
        let workload = read_jsonl(path.to_str().unwrap()).unwrap();
        assert_eq!(workload.connection_window, 12);
        assert_eq!(workload.actions.len(), 1);
        std::fs::remove_file(path).unwrap();
    }
}
