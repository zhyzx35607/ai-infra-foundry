use python_heap_dominator_analyzer::{analyze, benchmark, synthetic, HeapSnapshot, Limits};
use std::{env, fs, io::{self, Read}, process};

fn main() {
    if let Err(e) = run() { eprintln!("error: {e}"); process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("analyze") => {
            let path = args.get(1).ok_or("usage: heap-dominator analyze <snapshot.json> [--max-nodes N] [--max-edges N] [--top N] [--max-paths N]")?;
            let mut limits = Limits::default(); let mut i = 2;
            while i < args.len() { let value: usize = args.get(i+1).ok_or("missing option value")?.parse()?; match args[i].as_str() {
                "--max-nodes" => limits.max_nodes = value, "--max-edges" => limits.max_edges = value,
                "--top" => limits.top_retainers = value, "--max-paths" => limits.max_path_targets = value,
                _ => return Err(format!("unknown option {}", args[i]).into()),
            } i += 2; }
            let bytes = if path == "-" { let mut b = Vec::new(); io::stdin().read_to_end(&mut b)?; b } else { fs::read(path)? };
            let snapshot: HeapSnapshot = serde_json::from_slice(&bytes)?;
            println!("{}", serde_json::to_string_pretty(&analyze(&snapshot, limits)?)?);
        }
        Some("fixture") => {
            let kind = args.get(1).ok_or("usage: heap-dominator fixture <chain|diamond|cycle|disconnected> <output.json> [count]")?;
            if !["chain", "diamond", "cycle", "disconnected"].contains(&kind.as_str()) { return Err("unknown fixture kind".into()); }
            let path = args.get(2).ok_or("missing output path")?; let count = args.get(3).map(|v| v.parse()).transpose()?.unwrap_or(8);
            fs::write(path, serde_json::to_vec_pretty(&synthetic(kind, 0, count))?)?;
        }
        Some("benchmark") => {
            let seed: u64 = args.get(1).ok_or("usage: heap-dominator benchmark <seed> <nodes> [rounds]")?.parse()?;
            let count: usize = args.get(2).ok_or("missing node count")?.parse()?;
            let rounds = args.get(3).map(|v| v.parse()).transpose()?.unwrap_or(3);
            let snapshot = synthetic("random", seed, count);
            println!("{}", serde_json::to_string_pretty(&benchmark(&snapshot, rounds, Limits::default())?)?);
        }
        _ => return Err("usage: heap-dominator <analyze|fixture|benchmark> ...".into()),
    }
    Ok(())
}
