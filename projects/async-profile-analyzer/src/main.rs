use async_profile_analyzer::{
    analyze,
    events::read_events,
    synthetic::{generate, to_jsonl, Scenario},
};
use clap::{Parser, ValueEnum};
use std::{
    fs::File,
    io::{self, BufReader, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Analyze async task traces in timestamped JSONL format")]
struct Args {
    /// JSONL trace path, or - for stdin
    trace: Option<PathBuf>,
    /// Emit a deterministic built-in example instead of analyzing a trace
    #[arg(long, value_enum)]
    generate: Option<ScenarioArg>,
}
#[derive(Clone, Copy, ValueEnum)]
enum ScenarioArg {
    Contention,
    Starvation,
    AwaitCycle,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if let Some(s) = args.generate {
        let scenario = match s {
            ScenarioArg::Contention => Scenario::Contention,
            ScenarioArg::Starvation => Scenario::Starvation,
            ScenarioArg::AwaitCycle => Scenario::AwaitCycle,
        };
        io::stdout().write_all(to_jsonl(&generate(scenario))?.as_bytes())?;
        return Ok(());
    }
    let events = match args.trace {
        Some(path) if path.as_os_str() != "-" => read_events(BufReader::new(File::open(path)?))?,
        _ => read_events(BufReader::new(io::stdin().lock()))?,
    };
    let report = analyze(&events);
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
