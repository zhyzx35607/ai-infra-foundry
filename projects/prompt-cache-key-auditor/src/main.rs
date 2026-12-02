use prompt_cache_key_auditor::{analyze, Policy};
use std::{env, fs, io::{self, Read}, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("prompt-cache-key-auditor: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    for arg in env::args().skip(1) {
        if arg == "-h" || arg == "--help" {
            println!("Usage: prompt-cache-key-auditor [POLICY.json]\nReads policy JSON from stdin when no path is provided and writes one JSON analysis object.");
            return Ok(());
        }
        if path.replace(arg).is_some() { return Err("expected at most one policy path".into()); }
    }
    let source = if let Some(path) = path { fs::read_to_string(path)? } else { let mut input = String::new(); io::stdin().read_to_string(&mut input)?; input };
    let policy: Policy = serde_json::from_str(&source)?;
    println!("{}", serde_json::to_string(&analyze(&policy))?);
    Ok(())
}
