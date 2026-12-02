use raft_log_consistency_auditor::{audit, parse_bounded};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("raft-log-consistency-auditor: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    for arg in env::args().skip(1) {
        if arg == "-h" || arg == "--help" {
            println!("Usage: raft-log-consistency-auditor [FILE]\nReads version 1 JSON from FILE or stdin and emits one versioned JSON report.");
            return Ok(());
        }
        if path.replace(arg).is_some() {
            return Err("expected at most one input path".into());
        }
    }
    let mut bytes = Vec::new();
    if let Some(path) = path {
        bytes = fs::read(path)?;
    } else {
        io::stdin()
            .take(64 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
    }
    let input = parse_bounded(&bytes)?;
    let report = audit(&input)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
