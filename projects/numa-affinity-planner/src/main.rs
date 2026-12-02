use clap::Parser;
use numa_affinity_planner::{plan, Input};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Debug, Parser)]
#[command(about = "Plan deterministic NUMA-aware worker CPU affinity")]
struct Args {
    #[arg(value_name = "INPUT.json")]
    input: Option<PathBuf>,
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let mut json = String::new();
    if let Some(path) = args.input {
        json = fs::read_to_string(path)?;
    } else {
        io::stdin().read_to_string(&mut json)?;
    }
    let input: Input = serde_json::from_str(&json)?;
    println!("{}", serde_json::to_string_pretty(&plan(&input)?)?);
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
