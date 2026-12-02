use gpu_topology_planner::{plan, Topology, Weights, Workload};
use std::{env, fs, process};
#[derive(serde::Deserialize)]
struct Input {
    topology: Topology,
    workload: Workload,
    #[serde(default)]
    weights: Weights,
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = env::args().skip(1).collect();
    if a.len() != 1 {
        return Err("usage: gpu-topology-planner <input.json>".into());
    }
    let input: Input = serde_json::from_slice(&fs::read(&a[0])?)?;
    let result = plan(&input.topology, &input.workload, &input.weights)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("gpu-topology-planner: {e}");
        process::exit(2)
    }
}
