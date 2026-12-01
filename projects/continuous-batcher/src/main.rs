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
    /// Compare the workload under this batch token limit and the scenario's configured limit.
    #[arg(long)]
    compare_batch_tokens: Option<u32>,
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
    let metrics = simulate(scenario);
    if let Some(limit) = cli.compare_batch_tokens {
        let mut comparison = serde_json::Map::new();
        comparison.insert("configured".into(), serde_json::to_value(&metrics)?);
        let mut scenario: Scenario = serde_json::from_str(&source)?;
        scenario.config.max_batch_tokens = Some(limit);
        comparison.insert(
            "comparison".into(),
            serde_json::to_value(simulate(scenario))?,
        );
        println!("{}", serde_json::Value::Object(comparison));
    } else {
        println!("{}", serde_json::to_string(&metrics)?);
    }
    Ok(())
}
