use clap::Parser;
use logical_clock::{Config, Engine, Input};
use std::{fs, io::{self, BufRead}};

#[derive(Parser)]
#[command(about = "Deterministic event-time watermark and ordering engine")]
struct Cli { #[arg(short, long)] input: Option<String>, #[arg(long, default_value_t = 0)] lateness: i64, #[arg(long, default_value_t = 100_000)] max_buffer: usize }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let reader: Box<dyn BufRead> = if let Some(path) = cli.input { Box::new(io::BufReader::new(fs::File::open(path)?)) } else { Box::new(io::stdin().lock()) };
    let mut engine = Engine::new(Config { lateness: cli.lateness.max(0), max_buffer: cli.max_buffer });
    for line in reader.lines() { let line = line?; if line.trim().is_empty() { continue; } let input: Input = serde_json::from_str(&line)?; for output in engine.process(input) { println!("{}", serde_json::to_string(&output)?); } }
    for output in engine.finish() { println!("{}", serde_json::to_string(&output)?); }
    Ok(())
}
