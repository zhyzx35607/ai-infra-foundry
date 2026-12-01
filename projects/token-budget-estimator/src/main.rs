use std::io::{self, BufRead};
use token_budget_estimator::{budget, parse_request, ConservativeTokenizer};

fn main() {
    let mut limit = 8192u64;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--context-limit" {
            limit = args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                eprintln!("invalid context limit");
                std::process::exit(2)
            });
        } else {
            eprintln!("unknown argument: {arg}");
            std::process::exit(2);
        }
    }
    let mut failed = false;
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let result = line
            .map_err(|e| e.to_string())
            .and_then(|line| serde_json::from_str(&line).map_err(|e| e.to_string()))
            .and_then(parse_request)
            .and_then(|request| budget(&request, limit, &ConservativeTokenizer));
        match result {
            Ok(b) => {
                failed |= !b.fits;
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({"line": index + 1, "budget": b}))
                        .unwrap()
                );
            }
            Err(e) => {
                failed = true;
                println!("{}", serde_json::json!({"line": index + 1, "error": e}));
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
