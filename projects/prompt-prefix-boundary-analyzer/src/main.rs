use prompt_prefix_boundary_analyzer::{analyze, read_traces};
use std::{env, fs::File, io::{self, BufReader}, process};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut max_records = 100_000usize;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-records" => max_records = args.next().ok_or("--max-records requires a value")?.parse().map_err(|_| "invalid --max-records")?,
            "--help" | "-h" => { println!("Usage: prompt-prefix-boundary-analyzer [--max-records N] TRACE.jsonl\nReads tokenized candidate/request prompt pairs; use - for stdin."); return Ok(()); }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("expected exactly one JSONL trace path".into()),
        }
    }
    let path = path.ok_or("missing JSONL trace path (see --help)")?;
    let reader: Box<dyn io::BufRead> = if path == "-" { Box::new(io::BufReader::new(io::stdin().lock())) } else { Box::new(BufReader::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)) };
    for result in read_traces(reader, max_records)? {
        let analysis = analyze(&result);
        println!("{}", serde_json::to_string(&analysis).map_err(|e| e.to_string())?);
    }
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }
