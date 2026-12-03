use clap::Parser;
use seccomp_notify_simulator::{parse_bounded, simulate, MAX_INPUT_BYTES};
use std::{
    fs,
    io::{self, Read},
    process,
};

#[derive(Parser)]
#[command(about = "Deterministic seccomp user-notification policy simulator")]
struct Args {
    #[arg(value_name = "SCENARIO")]
    scenario: String,
}

fn run() -> Result<(), String> {
    let path = Args::parse().scenario;
    let input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(fs::File::open(path).map_err(|error| error.to_string())?)
    };
    let mut bytes = Vec::new();
    input
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let summary = simulate(&parse_bounded(&bytes)?)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
    );
    if summary.failed > 0 {
        process::exit(2);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(1);
    }
}
