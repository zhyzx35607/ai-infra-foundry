use http_retry_policy_sim::{compare, parse_jsonl};
use std::io::{self, Read, Write};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1);
    if std::env::args().len() > 2 {
        return Err("usage: http-retry-policy-sim [scenario.jsonl]".into());
    }
    let mut input = String::new();
    match path {
        Some(p) => std::fs::File::open(p)?
            .take(64 * 1024 * 1024 + 1)
            .read_to_string(&mut input)?,
        None => io::stdin()
            .take(64 * 1024 * 1024 + 1)
            .read_to_string(&mut input)?,
    };
    if input.len() > 64 * 1024 * 1024 {
        return Err("input exceeds 64 MiB limit".into());
    }
    let (scenario, policies) = parse_jsonl(&input)?;
    if scenario.requests > 1_000_000 {
        return Err("request count exceeds one million".into());
    }
    let reports = compare(&scenario, &policies)?;
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for report in reports {
        serde_json::to_writer(&mut out, &report)?;
        writeln!(out)?;
    }
    Ok(())
}
