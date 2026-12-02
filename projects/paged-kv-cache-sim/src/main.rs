use paged_kv_cache_sim::{seeded_workload, AdmissionPolicy, Simulator, Workload};
use std::{
    env, fs,
    io::{self, BufRead},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: paged-kv-cache-sim <replay|compare> [options]");
        std::process::exit(2)
    }
    let mode = &args[1];
    let mut seed = 1u64;
    let mut count = 100u32;
    let mut page = 16u32;
    let mut capacity = 1024usize;
    let mut policy = AdmissionPolicy::Reject;
    let mut input = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => {
                i += 1;
                seed = args[i].parse()?
            }
            "--count" => {
                i += 1;
                count = args[i].parse()?
            }
            "--page-size" => {
                i += 1;
                page = args[i].parse()?
            }
            "--capacity" => {
                i += 1;
                capacity = args[i].parse()?
            }
            "--policy" => {
                i += 1;
                policy = match args[i].as_str() {
                    "reject" => AdmissionPolicy::Reject,
                    "evict_oldest" => AdmissionPolicy::EvictOldest,
                    _ => return Err("unknown policy".into()),
                }
            }
            "--input" => {
                i += 1;
                input = Some(args[i].clone())
            }
            _ => return Err(format!("unknown argument {}", args[i]).into()),
        }
        i += 1
    }
    let workload = if let Some(path) = input {
        let f = fs::File::open(path)?;
        let mut req = Vec::new();
        for line in io::BufReader::new(f).lines() {
            let line = line?;
            if !line.trim().is_empty() {
                req.push(serde_json::from_str(&line)?);
            }
        }
        Workload {
            version: 1,
            requests: req,
        }
    } else {
        seeded_workload(seed, count)
    };
    if mode == "compare" {
        for p in [4, 8, 16, 32, 64] {
            let m = Simulator::new(p, capacity, policy)?.run(&workload)?;
            println!("{}", serde_json::to_string(&m)?);
        }
    } else {
        let m = Simulator::new(page, capacity, policy)?.run(&workload)?;
        println!("{}", serde_json::to_string(&m)?);
    }
    Ok(())
}
