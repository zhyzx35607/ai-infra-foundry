use async_backpressure_analyzer::{compare, Pipeline};
use std::io::{self, BufRead};

fn main() {
    let mut compare_mode = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--compare" => compare_mode = true,
            "-h" | "--help" => {
                eprintln!("Usage: async-backpressure [--compare] < scenarios.jsonl\nReads one pipeline JSON object per line and writes one JSON result per line. --compare emits one aggregate result.");
                return;
            }
            _ => {
                eprintln!("unknown option: {arg}");
                std::process::exit(2)
            }
        }
    }
    let stdin = io::stdin();
    let mut scenarios = Vec::new();
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let line = match line {
            Ok(v) => v,
            Err(e) => {
                eprintln!("stdin: {e}");
                std::process::exit(2)
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Pipeline>(&line) {
            Ok(v) => scenarios.push(v),
            Err(e) => {
                eprintln!("line {}: {e}", line_no + 1);
                std::process::exit(2)
            }
        }
    }
    if compare_mode {
        match compare(&scenarios).and_then(|v| {
            serde_json::to_string(&v)
                .map_err(|e| async_backpressure_analyzer::SimError(e.to_string()))
        }) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2)
            }
        }
    } else {
        for p in scenarios {
            match async_backpressure_analyzer::simulate(&p).and_then(|v| {
                serde_json::to_string(&v)
                    .map_err(|e| async_backpressure_analyzer::SimError(e.to_string()))
            }) {
                Ok(s) => println!("{s}"),
                Err(e) => {
                    eprintln!("{}: {e}", p.name);
                    std::process::exit(2)
                }
            }
        }
    }
}
