use inference_prefix_trie::{plan, Workload};
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() == 5 && args[1] == "--synthetic" {
        let workload = Workload::synthetic(
            args[2].parse().map_err(|_| "invalid seed")?,
            args[3].parse().map_err(|_| "invalid request count")?,
            64,
            args[4].parse().map_err(|_| "invalid block size")?,
        )?;
        let block: usize = args[4].parse().map_err(|_| "invalid block size")?;
        let report = plan(&workload, block)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if args.len() != 4 || args[1] != "--workload" {
        return Err("usage: inference-prefix-trie --workload PATH --block-size N | --synthetic SEED REQUESTS BLOCK_SIZE".into());
    }
    let input = fs::read_to_string(&args[2]).map_err(|e| format!("read workload: {e}"))?;
    let workload = Workload::parse(&input)?;
    let block = args[3]
        .strip_prefix("--block-size=")
        .ok_or("expected --block-size=N")?
        .parse()
        .map_err(|_| "invalid block size")?;
    let report = plan(&workload, block)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
