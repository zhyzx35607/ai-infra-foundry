use clap::Parser;
use continuous_batcher::{simulate, Scenario};
use std::{
    fs,
    io::{self, Read},
};

#[derive(Parser)]
#[command(about = "Deterministic token-budgeted continuous-batch simulator")]
struct Cli {
    #[arg(short, long)]
    input: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let source = if let Some(path) = cli.input {
        fs::read_to_string(path)?
    } else {
        let mut source = String::new();
        io::stdin().read_to_string(&mut source)?;
        source
    };
    let scenario: Scenario = serde_json::from_str(&source)?;
    println!("{}", serde_json::to_string(&simulate(scenario))?);
    Ok(())
}
