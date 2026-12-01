use clap::Parser;
use collective_sim::Scenario;
use std::{
    fs,
    io::{self, Read},
};
#[derive(Parser)]
#[command(about = "Estimate distributed GPU collective communication cost")]
struct Cli {
    #[arg(short, long)]
    input: Option<String>,
    #[arg(long)]
    benchmark: bool,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let source = if let Some(path) = cli.input {
        fs::read_to_string(path)?
    } else {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s)?;
        s
    };
    let scenario: Scenario = serde_json::from_str(&source)?;
    let output = if cli.benchmark {
        serde_json::to_value(scenario.benchmark()?)?
    } else {
        serde_json::to_value(scenario.simulate()?)?
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
