use prompt_regression_engine::{compare, read_corpus};
use serde_json::json;
use std::{env, fs::File, io::{self, BufReader}, process};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut max_cases = 10_000usize;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-cases" => max_cases = args.next().ok_or("--max-cases requires a value")?.parse().map_err(|_| "invalid --max-cases")?,
            "--help" | "-h" => { println!("Usage: prompt-regression-engine [--max-cases N] CORPUS.jsonl\nEach JSONL row contains id, expected, actual, and versioned config."); return Ok(()); }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("expected exactly one JSONL corpus path".into()),
        }
    }
    let path = path.ok_or("missing JSONL corpus path (see --help)")?;
    let reader: Box<dyn io::BufRead> = if path == "-" { Box::new(io::BufReader::new(io::stdin().lock())) } else { Box::new(BufReader::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)) };
    let cases = read_corpus(reader, max_cases)?;
    let mut passed = 0usize;
    let reports: Vec<_> = cases.iter().map(|case| {
        let outcome = compare(case);
        passed += usize::from(outcome.passed);
        json!({"id":case.id,"passed":outcome.passed,"score":outcome.score,"classification":outcome.classification,"mismatches":outcome.findings.iter().map(|finding| json!({"path":finding.path,"kind":finding.kind})).collect::<Vec<_>>()})
    }).collect();
    let summary = json!({"config_version":1,"cases":cases.len(),"passed":passed,"failed":cases.len()-passed,"pass_rate":if cases.is_empty() { 1.0 } else { passed as f64 / cases.len() as f64 },"results":reports});
    println!("{}", serde_json::to_string(&summary).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }
