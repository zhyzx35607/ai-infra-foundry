use clap::{Parser, Subcommand, ValueEnum};
use prefix_kv_cache::{simulate, Policy};

#[derive(Parser)]
#[command(about = "Deterministic prefix KV-cache simulator")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)]
enum Command {
    Simulate { #[arg(long, default_value_t = 7)] seed: u64, #[arg(long, default_value_t = 1000)] requests: usize,
        #[arg(long, default_value_t = 64)] capacity_blocks: usize, #[arg(long, value_enum, default_value_t = PolicyArg::Lru)] policy: PolicyArg },
    Benchmark { #[arg(long, default_value_t = 7)] seed: u64, #[arg(long, default_value_t = 10000)] requests: usize,
        #[arg(long, default_value_t = 64)] capacity_blocks: usize },
}
#[derive(Clone, Copy, ValueEnum)]
enum PolicyArg { Lru, CostAware }
impl From<PolicyArg> for Policy { fn from(p: PolicyArg) -> Self { match p { PolicyArg::Lru => Policy::Lru, PolicyArg::CostAware => Policy::CostAware } } }
fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Simulate { seed, requests, capacity_blocks, policy } => {
            println!("{}", serde_json::to_string(&simulate(seed, requests, capacity_blocks, policy.into()))?);
        }
        Command::Benchmark { seed, requests, capacity_blocks } => {
            let lru = simulate(seed, requests, capacity_blocks, Policy::Lru);
            let cost = simulate(seed, requests, capacity_blocks, Policy::CostAware);
            println!("{}", serde_json::json!({"seed":seed,"requests":requests,"capacity_blocks":capacity_blocks,"lru":lru,"cost_aware":cost}));
        }
    }
    Ok(())
}
