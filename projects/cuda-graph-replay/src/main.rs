use cuda_graph_replay::{seeded, Workload};
use std::{
    env,
    io::{self, BufRead},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let a: Vec<String> = env::args().collect();
    if a.get(1).map(String::as_str) == Some("generate") {
        let seed = a
            .get(2)
            .ok_or("usage: cuda-graph-replay generate SEED")?
            .parse::<u64>()
            .map_err(|e| e.to_string())?;
        println!("{}", serde_json::to_string(&seeded(seed)).unwrap());
        return Ok(());
    }
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let w: Workload = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let out = w.compare()?;
        println!(
            "{}",
            serde_json::json!({"name":w.name,"replay_count":w.replay_count,"scenarios":out})
        );
    }
    Ok(())
}
