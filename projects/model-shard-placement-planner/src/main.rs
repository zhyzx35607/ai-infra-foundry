use clap::Parser;
use model_shard_placement_planner::{compare, Input};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "model-shard-placement-planner",
    about = "Compare topology-aware model shard placements"
)]
struct Cli {
    #[arg(default_value = "-")]
    input: PathBuf,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("model-shard-placement-planner: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let mut bytes = Vec::new();
    if cli.input.as_os_str() == "-" {
        io::stdin()
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
    } else {
        fs::File::open(&cli.input)
            .map_err(|e| format!("cannot open {}: {e}", cli.input.display()))?
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read {}: {e}", cli.input.display()))?;
    }
    if bytes.len() > 1_048_576 {
        return Err("input exceeds 1 MiB".into());
    }
    let input: Input = serde_json::from_slice(&bytes).map_err(|e| format!("invalid input: {e}"))?;
    let result = compare(&input).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(io::stdout().lock(), &result).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
