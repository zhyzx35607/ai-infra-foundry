use secret_scanner_core::{aggregate, redact, Detector, Rule};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

#[derive(Deserialize)]
struct Request {
    #[serde(default = "default_op")]
    op: String,
    #[serde(default)]
    rules: Option<Vec<Rule>>,
    #[serde(default)]
    input: Option<String>,
    #[serde(default)]
    chunks: Option<Vec<String>>,
    #[serde(default)]
    input_limit: Option<usize>,
}
fn default_op() -> String {
    "scan".into()
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut rules_path: Option<PathBuf> = None;
    let mut default_limit = 1_048_576usize;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rules" => rules_path = Some(args.next().ok_or("--rules requires a file")?.into()),
            "--max-input-bytes" => {
                default_limit = args
                    .next()
                    .ok_or("--max-input-bytes requires a number")?
                    .parse()?
            }
            "--help" | "-h" => {
                println!("secret-scanner [--rules FILE] [--max-input-bytes N]\nJSONL requests contain op (scan|redact|count), input or chunks, and optional rules.");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let initial_rules = if let Some(path) = rules_path {
        Some(serde_json::from_slice::<Vec<Rule>>(&std::fs::read(path)?)?)
    } else {
        None
    };

    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let result = process(&line, initial_rules.as_deref(), default_limit);
        match result {
            Ok(value) => serde_json::to_writer(&mut stdout, &value)?,
            Err(error) => serde_json::to_writer(&mut stdout, &json!({"error": error.to_string()}))?,
        }
        stdout.write_all(b"\n")?;
    }
    Ok(())
}

fn process(
    line: &str,
    initial_rules: Option<&[Rule]>,
    default_limit: usize,
) -> Result<Value, Box<dyn std::error::Error>> {
    let request: Request = serde_json::from_str(line)?;
    let rules = request
        .rules
        .or_else(|| initial_rules.map(ToOwned::to_owned))
        .ok_or("no rules supplied")?;
    let detector = Detector::compile(rules)?;
    let limit = request
        .input_limit
        .unwrap_or(default_limit)
        .min(default_limit);
    let chunks = request
        .chunks
        .unwrap_or_else(|| vec![request.input.unwrap_or_default()]);
    let size = chunks.iter().map(String::len).sum::<usize>();
    if size > limit {
        return Err(format!("input exceeds {limit} byte limit").into());
    }
    let matches = detector.scan_chunks(chunks.iter().map(String::as_bytes), limit)?;
    let counts = aggregate(&matches);
    let mut result = json!({"matches": matches, "counts": counts});
    if request.op == "redact" {
        let raw = chunks.concat();
        let safe = redact(raw.as_bytes(), &matches);
        result["redacted"] = Value::String(String::from_utf8(safe)?);
    } else if request.op != "scan" && request.op != "count" {
        return Err(format!("unknown operation {}", request.op).into());
    }
    Ok(result)
}
