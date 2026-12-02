use ebpf_abstract_interpreter::analyze;
use serde::Serialize;
use std::{env, fs, process};

#[derive(Serialize)]
struct Output {
    analysis: Option<ebpf_abstract_interpreter::Analysis>,
    error: Option<String>,
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 {
        eprintln!("usage: ebpf-abstract-interpreter <bytecode-file> [max-steps]");
        process::exit(2);
    }
    let max_steps = match args.get(2) {
        Some(value) => match value.parse::<usize>() {
            Ok(value) => value,
            Err(_) => {
                eprintln!("max-steps must be a non-negative integer");
                process::exit(2);
            }
        },
        None => 100_000,
    };
    let output = match fs::read(&args[1]) {
        Ok(bytes) => match analyze(&bytes, max_steps) {
            Ok(analysis) => Output {
                analysis: Some(analysis),
                error: None,
            },
            Err(error) => Output {
                analysis: None,
                error: Some(error.to_string()),
            },
        },
        Err(error) => Output {
            analysis: None,
            error: Some(error.to_string()),
        },
    };
    println!(
        "{}",
        serde_json::to_string(&output).expect("serialize JSON")
    );
}
