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
        Some("run") if args.len() == 2 || args.len() == 4 && args[2] == "--seed" => {
            let mut workload = read_jsonl(&args[1])?;
            if args.len() == 4 {
                workload.seed = args[3].parse()?;
            }
            print_report(workload.simulate()?);
        }
        Some("sweep") if args.len() == 1 => run_sweep()?,
        _ => return Err("usage: http2-flow-control-sim scenario <competing|starvation> | run <workload.jsonl> [--seed <u64>] | sweep".into()),
    }
    Ok(())
}

fn read_jsonl(path: &str) -> Result<Workload, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut config = serde_json::Map::new();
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
            if let Some(object) = value.as_object() {
                config.extend(
                    object
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
        }
    }
    Ok(http2_flow_control_sim::workload_from_config(
        &serde_json::Value::Object(config).to_string(),
        actions,
    )?)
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
        serde_json::to_string(&report.summary()).expect("summary is serializable")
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
                horizon_ticks: None,
                seed: 0,
                sender_policy: SenderPolicy::default(),
                receiver_policy: ReceiverPolicy::default(),
                scheduler: Scheduler::default(),
                generated: None,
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
                report.sent_bytes, report.utilization, report.starvation_detected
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
