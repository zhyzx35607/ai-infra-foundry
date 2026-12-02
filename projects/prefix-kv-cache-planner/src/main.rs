use prefix_kv_cache_planner::{parse_workload, simulate, Policy};
use std::{env, fs, io::{self, Read}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input_path = None;
    let mut policy = Policy::Lru;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input_path = Some(args.next().ok_or("--input requires a path")?),
            "--policy" => policy = match args.next().as_deref() { Some("lru") => Policy::Lru, Some("cost-aware") => Policy::CostAware, _ => return Err("--policy must be lru or cost-aware".into()) },
            "--help" | "-h" => { println!("Usage: prefix-kv-cache-planner [--input FILE] [--policy lru|cost-aware]\nReads JSON from stdin when --input is omitted."); return Ok(()); },
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let input = if let Some(path) = input_path { fs::read_to_string(path)? } else { let mut s = String::new(); io::stdin().take(64 * 1024 * 1024 + 1).read_to_string(&mut s)?; s };
    let workload = parse_workload(&input)?;
    println!("{}", serde_json::to_string_pretty(&simulate(&workload, policy)?)?);
    Ok(())
}
