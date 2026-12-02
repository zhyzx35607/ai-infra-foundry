use clap::Parser;
use speculative_decode_simulator::{simulate, Config};
use std::{
    fs,
    io::{self, Read},
};

#[derive(Parser)]
#[command(about = "Seeded virtual-time speculative decoding cost simulator")]
struct Cli {
    #[arg(short, long)]
    input: Option<String>,
    #[arg(long)]
    sweep_acceptance: Option<String>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let mut source = String::new();
    if let Some(path) = cli.input {
        source = fs::read_to_string(path)?
    } else {
        io::stdin().read_to_string(&mut source)?;
    }
    let c: Config = if source.trim().is_empty() {
        Config::default()
    } else {
        serde_json::from_str(&source)?
    };
    if let Some(points) = cli.sweep_acceptance {
        let mut results = Vec::new();
        for value in points.split(',') {
            let p: f64 = value.parse()?;
            let mut scenario = c.clone();
            scenario.acceptance_probability = p;
            scenario.acceptance_distribution.clear();
            results.push(simulate(&scenario)?);
        }
        println!("{}", serde_json::to_string_pretty(&results)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&simulate(&c)?)?);
    }
    Ok(())
}
