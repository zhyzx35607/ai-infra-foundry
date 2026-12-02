use clap::{Parser, ValueEnum};
use gpu_collective_sim::{simulate, synthetic_topology, Algorithm, Collective};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read},
};
#[derive(Parser)]
#[command(about = "Deterministic GPU collective cost simulator")]
struct Cli {
    #[arg(long, value_enum, default_value = "ring")]
    algorithm: AlgorithmArg,
    #[arg(long, value_enum, default_value = "all-reduce")]
    collective: CollectiveArg,
    #[arg(long, default_value_t = 8)]
    ranks: usize,
    #[arg(long,default_value_t=1<<20)]
    bytes: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    topology: Option<String>,
    #[arg(long)]
    benchmark: bool,
}
#[derive(Clone, Copy, ValueEnum)]
enum AlgorithmArg {
    Ring,
    Tree,
}
impl From<AlgorithmArg> for Algorithm {
    fn from(x: AlgorithmArg) -> Self {
        match x {
            AlgorithmArg::Ring => Self::Ring,
            AlgorithmArg::Tree => Self::Tree,
        }
    }
}
#[derive(Clone, Copy, ValueEnum)]
enum CollectiveArg {
    AllReduce,
    AllGather,
    ReduceScatter,
}
impl From<CollectiveArg> for Collective {
    fn from(x: CollectiveArg) -> Self {
        match x {
            CollectiveArg::AllReduce => Self::AllReduce,
            CollectiveArg::AllGather => Self::AllGather,
            CollectiveArg::ReduceScatter => Self::ReduceScatter,
        }
    }
}
#[derive(Serialize)]
struct Benchmark {
    seed: u64,
    results: Vec<gpu_collective_sim::Estimate>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let c = Cli::parse();
    let mut input = String::new();
    let topology = if let Some(path) = c.topology {
        if path == "-" {
            io::stdin().read_to_string(&mut input)?;
            serde_json::from_str(&input)?
        } else {
            serde_json::from_slice(&fs::read(path)?)?
        }
    } else {
        synthetic_topology(c.ranks, c.seed)
    };
    let output = if c.benchmark {
        let mut results = Vec::new();
        for bytes in [1024, 1 << 20, 64 << 20] {
            for algorithm in [Algorithm::Ring, Algorithm::Tree] {
                results.push(simulate(&topology, c.collective.into(), algorithm, bytes)?);
            }
        }
        Benchmark {
            seed: c.seed,
            results,
        }
    } else {
        let result = simulate(&topology, c.collective.into(), c.algorithm.into(), c.bytes)?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
