use clap::Parser;
use incremental_dataflow_core::{Engine, Event, Snapshot};
use serde::Serialize;
use std::io::{self, BufRead, Write};
#[derive(Serialize)]
struct WorkloadReport {
    snapshots: Vec<Snapshot>,
    incremental_updates: usize,
    reference_rows: usize,
    work_avoided: usize,
}

#[derive(Parser)]
#[command(about = "Run JSONL differential dataflow workloads")]
struct Args {
    #[arg(long, default_value_t = 100_000)]
    max_updates: usize,
}
fn main() {
    let args = Args::parse();
    let mut engine = Engine::new(args.max_updates).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2)
    });
    let stdin = io::stdin();
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let line = line.unwrap_or_else(|error| {
            eprintln!("input error: {error}");
            std::process::exit(1)
        });
        let event: Event = serde_json::from_str(&line).unwrap_or_else(|error| {
            eprintln!("line {}: {error}", line_no + 1);
            std::process::exit(1)
        });
        let value = match event {
            Event::Run { steps } => {
                let mut snapshots = Vec::new();
                let mut incremental_updates = 0usize;
                let mut reference_rows = 0usize;
                for step in steps {
                    match engine.run_step(step) {
                        Ok(snapshot) => {
                            incremental_updates =
                                incremental_updates.saturating_add(snapshot.emitted);
                            for (name, expected) in &snapshot.views {
                                let actual = engine.full_recompute(name).unwrap_or_else(|error| {
                                    eprintln!("line {}: {error}", line_no + 1);
                                    std::process::exit(1)
                                });
                                if &actual != expected {
                                    eprintln!(
                                        "line {}: reference mismatch for {name}",
                                        line_no + 1
                                    );
                                    std::process::exit(1);
                                }
                                reference_rows = reference_rows.saturating_add(actual.len());
                            }
                            snapshots.push(snapshot);
                        }
                        Err(error) => {
                            eprintln!("line {}: {error}", line_no + 1);
                            std::process::exit(1)
                        }
                    }
                }
                serde_json::to_value(WorkloadReport {
                    snapshots,
                    incremental_updates,
                    reference_rows,
                    work_avoided: reference_rows.saturating_sub(incremental_updates),
                })
                .unwrap()
            }
            definition => {
                if let Err(error) = engine.define(definition) {
                    eprintln!("line {}: {error}", line_no + 1);
                    std::process::exit(1);
                }
                serde_json::Value::Null
            }
        };
        serde_json::to_writer(&mut output, &value).unwrap();
        writeln!(output).unwrap();
    }
}
