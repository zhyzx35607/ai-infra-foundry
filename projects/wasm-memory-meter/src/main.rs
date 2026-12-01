use std::{path::PathBuf, process::ExitCode, time::Duration};

use clap::{Parser, Subcommand};
use wasm_memory_meter::{execute, Limits};

#[derive(Parser)]
#[command(about = "Run WebAssembly with deterministic fuel and bounded resources")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run {
        module: PathBuf,
        #[arg(long, default_value = "run")]
        export: String,
        #[arg(long, default_value_t = 1_000_000)]
        fuel: u64,
        #[arg(long, default_value_t = 64 * 1024 * 1024)]
        memory_bytes: usize,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        #[arg(long, default_value = "")]
        input: String,
        #[arg(long, default_value_t = 1024 * 1024)]
        input_limit_bytes: usize,
        #[arg(long, default_value_t = 1024 * 1024)]
        output_bytes: usize,
    },
    Bench {
        module: PathBuf,
        #[arg(long, default_value = "run")]
        export: String,
        #[arg(long, default_value_t = 10)]
        iterations: usize,
        #[arg(long, default_value_t = 1_000_000)]
        fuel: u64,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Run {
            module,
            export,
            fuel,
            memory_bytes,
            timeout_ms,
            input,
            input_limit_bytes,
            output_bytes,
        } => {
            let limits = Limits {
                fuel,
                memory_bytes,
                wall_clock: Duration::from_millis(timeout_ms),
                input_bytes: input_limit_bytes,
                output_bytes,
            };
            execute(&module, &export, input.as_bytes(), &limits).map_or_else(
                |error| {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                },
                |record| {
                    let success = record.termination == wasm_memory_meter::Termination::Completed;
                    println!(
                        "{}",
                        serde_json::to_string(&record).expect("record is serializable")
                    );
                    if success {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                },
            )
        }
        Command::Bench {
            module,
            export,
            iterations,
            fuel,
        } => {
            if iterations == 0 {
                eprintln!("iterations must be greater than zero");
                return ExitCode::FAILURE;
            }
            let limits = Limits {
                fuel,
                ..Limits::default()
            };
            let started = std::time::Instant::now();
            let mut records = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                match execute(&module, &export, &[], &limits) {
                    Ok(record)
                        if record.termination == wasm_memory_meter::Termination::Completed =>
                    {
                        records.push(record)
                    }
                    Ok(record) => {
                        eprintln!("benchmark execution terminated as {:?}", record.termination);
                        return ExitCode::FAILURE;
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            let elapsed_ns = started.elapsed().as_nanos();
            let fuel_total: u64 = records
                .iter()
                .filter_map(|record| record.consumed_fuel)
                .sum();
            println!(
                "{}",
                serde_json::json!({
                    "iterations": iterations,
                    "elapsed_ns": elapsed_ns,
                    "total_consumed_fuel": fuel_total,
                    "mean_consumed_fuel": fuel_total as f64 / iterations as f64,
                })
            );
            ExitCode::SUCCESS
        }
    }
}
