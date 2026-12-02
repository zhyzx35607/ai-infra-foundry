use http_cache_policy_evaluator::{evaluate, Input, MAX_HEADER_BYTES};
use std::{
    env, fs,
    io::{self, Read},
    process,
};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    let args = env::args().skip(1);
    for a in args {
        match a.as_str() {
            "--max-input" => {}
            "-h" | "--help" => {
                println!("Usage: http-cache-policy-evaluator [FILE] < input.json");
                return Ok(());
            }
            _ if path.is_none() => path = Some(a),
            _ => return Err("unexpected argument".into()),
        }
    }
    let mut bytes = Vec::new();
    if let Some(p) = path {
        bytes = fs::read(p)?;
    } else {
        io::stdin()
            .take((MAX_HEADER_BYTES * 4 + 1) as u64)
            .read_to_end(&mut bytes)?;
    }
    if bytes.len() > MAX_HEADER_BYTES * 4 {
        return Err("input exceeds bounded 64 KiB limit".into());
    }
    let input: Input = serde_json::from_slice(&bytes)?;
    let result = evaluate(input);
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("http-cache-policy-evaluator: {e}");
        process::exit(2)
    }
}
