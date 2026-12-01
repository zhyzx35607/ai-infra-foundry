use clap::{Parser, Subcommand};
use columnar_cache::Cache;
use std::path::PathBuf;
#[derive(Parser)]
#[command(about = "Local content-addressed columnar transformation cache")]
struct Cli {
    #[arg(short, long, default_value = ".columnar-cache")]
    store: PathBuf,
    #[arg(long, default_value_t = 1_073_741_824)]
    budget: u64,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Inspect,
    Verify,
    Compact,
    Bench {
        #[arg(long, default_value_t = 100)]
        records: usize,
        #[arg(long, default_value_t = 8)]
        columns: usize,
        #[arg(long, default_value_t = 1000)]
        rows: usize,
    },
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let c = Cache::open(cli.store, cli.budget)?;
    match cli.command {
        Command::Inspect => {
            for (k, n) in c.inspect() {
                println!("{k} {n} bytes")
            }
            println!("stats {}", serde_json::to_string(&c.stats())?);
        }
        Command::Verify => {
            let (g, b) = c.verify();
            println!("valid={g} corrupt={b}");
            if b > 0 {
                std::process::exit(2)
            }
        }
        Command::Compact => println!("removed={}", c.compact()?),
        Command::Bench {
            records,
            columns,
            rows,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&c.benchmark(records, columns, rows)?)?
        ),
    }
    Ok(())
}
