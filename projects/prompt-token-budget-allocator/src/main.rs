use prompt_token_budget_allocator::{allocate, ConservativeEstimator, Request};
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) { eprintln!("failed to read request: {error}"); std::process::exit(2); }
    let result = serde_json::from_str::<Request>(&input)
        .map_err(|e| format!("invalid request: {e}"))
        .and_then(|request| allocate(&request, &ConservativeEstimator).map_err(|e| e.to_string()));
    match result {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).expect("report serialization")),
        Err(error) => { eprintln!("allocation failed: {error}"); std::process::exit(1); }
    }
}
