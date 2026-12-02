use serde::Deserialize;
use std::io::{self, BufRead};
use token_offset_alignment::{validate, Token};
#[derive(Deserialize)]
struct Input {
    source_bytes: u64,
    tokens: Vec<Token>,
}
fn main() {
    for (line_no, line) in io::stdin().lock().lines().enumerate() {
        let result = line.map_err(|e| e.to_string()).and_then(|line| {
            let input: Input = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            serde_json::to_string(&validate(&input.tokens, input.source_bytes))
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("line {}: {error}", line_no + 1);
                std::process::exit(2);
            }
        }
    }
}
