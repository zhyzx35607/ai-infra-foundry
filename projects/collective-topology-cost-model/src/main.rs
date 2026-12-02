use clap::Parser;
use collective_topology_cost_model::{estimate, Algorithm, Collective, Topology};
use std::{fs, process};

#[derive(Parser)]
#[command(about = "Estimate collective communication costs over a directed GPU topology")]
struct Args {
    #[arg(long)] topology: String,
    #[arg(long, value_delimiter = ',', required = true)] message_bytes: Vec<u64>,
    #[arg(long, value_delimiter = ',', default_value = "all_reduce,all_gather,reduce_scatter")] collectives: Vec<String>,
    #[arg(long, value_delimiter = ',', default_value = "ring,tree")] algorithms: Vec<String>,
}
fn run() -> Result<(), String> {
    let args = Args::parse();
    let topology: Topology = serde_json::from_slice(&fs::read(&args.topology).map_err(|e| e.to_string())?).map_err(|e| format!("invalid topology JSON: {e}"))?;
    topology.validate()?;
    let collectives: Vec<Collective> = args.collectives.iter().map(|v| match v.as_str() { "all_reduce" => Ok(Collective::AllReduce), "all_gather" => Ok(Collective::AllGather), "reduce_scatter" => Ok(Collective::ReduceScatter), _ => Err(format!("unknown collective {v}")) }).collect::<Result<_,_>>()?;
    let algorithms: Vec<Algorithm> = args.algorithms.iter().map(|v| match v.as_str() { "ring" => Ok(Algorithm::Ring), "tree" => Ok(Algorithm::Tree), _ => Err(format!("unknown algorithm {v}")) }).collect::<Result<_,_>>()?;
    let mut estimates = Vec::new();
    for size in args.message_bytes { for &collective in &collectives { for &algorithm in &algorithms { estimates.push(estimate(&topology, collective, algorithm, size)?); } } }
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"estimates":estimates})).map_err(|e| e.to_string())?);
    Ok(())
}
fn main() { if let Err(e) = run() { eprintln!("error: {e}"); process::exit(1); } }
