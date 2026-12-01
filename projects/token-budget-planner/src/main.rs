use clap::{Parser, ValueEnum};
use std::io::{self, BufRead, Write};
use token_budget_planner::{plan, Algorithm, ModelBudget, Request};

#[derive(Parser)]
#[command(about="Deterministic context segment admission planner")]
struct Cli { #[arg(long)] model: String, #[arg(long)] context_tokens: u64, #[arg(long, default_value_t=0)] safety_margin: u64, #[arg(long, value_enum, default_value_t=Mode::Greedy)] algorithm: Mode }
#[derive(Clone, Copy, ValueEnum)] enum Mode { Greedy, Knapsack }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli=Cli::parse(); let algorithm=match cli.algorithm { Mode::Greedy=>Algorithm::Greedy, Mode::Knapsack=>Algorithm::Knapsack };
    let budget=ModelBudget{model:cli.model,context_tokens:cli.context_tokens,safety_margin:cli.safety_margin};
    let stdin=io::stdin(); let mut out=io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() { let line=line?; if line.trim().is_empty(){continue;} let request:Request=serde_json::from_str(&line)?; let result=plan(&[request],&budget,algorithm)?; writeln!(out,"{}",serde_json::to_string(&result)?)?; }
    Ok(())
}
