use serde::Deserialize;
use sparse_attention_layout_planner::{LayoutSpec, Report};
use std::{env, fs, io::{self, Read}, process};

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Analyze { spec: LayoutSpec },
    Sweep { sequence_lengths: Vec<usize>, patterns: Vec<sparse_attention_layout_planner::Pattern>, block_sizes: Vec<usize> },
}

fn execute(request: Request) -> Result<serde_json::Value, String> {
    match request {
        Request::Analyze { spec } => serde_json::to_value(spec.analyze().map_err(|e| e.to_string())?).map_err(|e| e.to_string()),
        Request::Sweep { sequence_lengths, patterns, block_sizes } => {
            if block_sizes.is_empty() || patterns.is_empty() { return Err("sweep requires patterns and block_sizes".into()); }
            let mut reports = Vec::<Report>::new();
            for pattern in patterns {
                for &block_size in &block_sizes {
                    reports.push(LayoutSpec { sequence_lengths: sequence_lengths.clone(), block_size, pattern: pattern.clone() }.analyze()?);
                }
            }
            serde_json::to_value(reports).map_err(|e| e.to_string())
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() > 2 { return Err("usage: sparse-attention-layout-planner [request.json] (or provide JSON on stdin)".into()); }
    let input = if let Some(path) = args.get(1) { fs::read_to_string(path).map_err(|e| format!("read request: {e}"))? } else { let mut s = String::new(); io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?; s };
    let request: Request = serde_json::from_str(&input).map_err(|e| format!("invalid request: {e}"))?;
    let output = execute(request)?;
    println!("{}", serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }
