use kernel_shape_planner::{plan, OpKind, Policy, Workload};
use serde::Serialize;
use std::env;
use std::fs;

#[derive(Serialize)]
struct Comparison { policy: Policy, plan: kernel_shape_planner::Plan }

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let workloads: Vec<Workload> = if args.get(1).map(String::as_str) == Some("generate") {
        let seed = args.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(1);
        let mut state = seed;
        (0..32).map(|i| { state = state.wrapping_mul(6364136223846793005).wrapping_add(1); let bucket = [64, 128, 256][(state as usize) % 3]; let n = bucket - ((state >> 32) % (bucket / 5)); Workload { id: format!("shape-{i:03}"), operation: OpKind::Elementwise, dimensions: vec![n], strides: vec![1], dtype: "f16".into(), frequency: 1 + ((state >> 16) % 100), latency_us: None } }).collect()
    } else {
        let path = args.get(1).ok_or("usage: kernel-shape-planner <workload.json> | generate [seed]")?;
        serde_json::from_str(&fs::read_to_string(path)?)?
    };
    let mut comparisons = Vec::new();
    for max_families in [1, 4, 8, 16] {
        let policy = Policy { max_families, ..Policy::default() };
        comparisons.push(Comparison { plan: plan(&workloads, &policy), policy });
    }
    println!("{}", serde_json::to_string_pretty(&comparisons)?);
    Ok(())
}
