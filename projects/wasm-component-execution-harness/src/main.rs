use clap::Parser;
use std::{fs, path::PathBuf};
use wasm_component_execution_harness::{execute, ConfigFile, HarnessError};

#[derive(Parser)]
#[command(about = "Fuel, memory, and deadline bounded WASM component runner")]
struct Args {
    #[arg(long)]
    component: PathBuf,
    #[arg(long, default_value = "null", conflicts_with = "input_file")]
    input: String,
    #[arg(long, conflicts_with = "input")]
    input_file: Option<PathBuf>,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    fuel: Option<u64>,
    #[arg(long)]
    memory: Option<usize>,
    #[arg(long)]
    input_limit: Option<usize>,
    #[arg(long)]
    timeout_ms: Option<u64>,
}

fn main() {
    let args = Args::parse();
    let mut config = match args.config {
        Some(path) => match fs::read(path).map_err(HarnessError::Io).and_then(|bytes| {
            serde_json::from_slice(&bytes)
                .map_err(|error| HarnessError::Configuration(error.to_string()))
        }) {
            Ok(config) => config,
            Err(error) => fail(error),
        },
        None => ConfigFile::default(),
    };
    if let Some(fuel) = args.fuel {
        config.limits.fuel = fuel;
    }
    if let Some(memory) = args.memory {
        config.limits.memory_bytes = memory;
    }
    if let Some(input_limit) = args.input_limit {
        config.limits.input_bytes = input_limit;
    }
    if let Some(timeout) = args.timeout_ms {
        config.limits.deadline_ms = timeout;
    }
    let input = match args.input_file {
        Some(path) => fs::read_to_string(path).unwrap_or_else(|error| fail(error)),
        None => args.input,
    };
    match execute(&args.component, &input, &config) {
        Ok(outcome) => println!(
            "{}",
            serde_json::to_string(&outcome).expect("outcome serializes")
        ),
        Err(error) => fail(error),
    }
}

fn fail(error: impl std::fmt::Display) -> ! {
    println!(
        "{}",
        serde_json::json!({"outcome":"malformed_component","error":error.to_string()})
    );
    std::process::exit(2)
}
