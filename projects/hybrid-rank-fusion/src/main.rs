use hybrid_rank_fusion::{fuse, read_scenarios, MAX_SCENARIOS};
use serde_json::json;
use std::{env, fs::File, io::{self, BufReader}, process};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut max_scenarios = MAX_SCENARIOS;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-scenarios" => max_scenarios = args.next().ok_or("--max-scenarios requires a value")?.parse().map_err(|_| "invalid --max-scenarios")?,
            "--help" | "-h" => { println!("Usage: hybrid-rank-fusion [--max-scenarios N] SCENARIOS.jsonl\nEach line contains id, strategy, source result lists, and optional output limit; use - to read stdin."); return Ok(()); }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("expected exactly one JSONL scenario path".into()),
        }
    }
    let path = path.ok_or("missing JSONL scenario path (see --help)")?;
    let reader: Box<dyn io::BufRead> = if path == "-" { Box::new(io::BufReader::new(io::stdin().lock())) } else { Box::new(BufReader::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)) };
    let scenarios = read_scenarios(reader, max_scenarios)?;
    for scenario in &scenarios {
        let result = fuse(scenario)?;
        println!("{}", serde_json::to_string(&json!({"id":result.id,"strategy":result.strategy,"documents":result.documents})).map_err(|e| e.to_string())?);
    }
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }
