use dp_budget_accountant::{compose, parse, parse_jsonl, MAX_INPUT_BYTES};
use std::{
    env, fs,
    io::{self, Read},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 2 || a.len() > 4 {
        return Err("usage: dp-accountant <schedule.json|-> [basic|renyi] [json|jsonl]".into());
    }
    let mut bytes = Vec::new();
    if a[1] == "-" {
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
    } else {
        fs::File::open(&a[1])?
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
    }
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 8 MiB".into());
    }
    let input = String::from_utf8(bytes)?;
    let s = match a.get(3).map(String::as_str).unwrap_or("json") {
        "json" => parse(&input)?,
        "jsonl" => parse_jsonl(&input)?,
        _ => return Err("format must be json or jsonl".into()),
    };
    let r = compose(&s, a.get(2).map(String::as_str).unwrap_or("renyi"))?;
    println!("{}", serde_json::to_string_pretty(&r)?);
    Ok(())
}
