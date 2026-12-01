use clap::Parser;
use std::{
    fs,
    io::{self, Read},
};
use tensor_shard_planner::Scenario;

#[derive(Parser)]
#[command(about = "Plan tensor-parallel shards and estimate communication volume")]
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
    println!("{}", serde_json::to_string_pretty(&scenario.plan()?)?);
    Ok(())
}
