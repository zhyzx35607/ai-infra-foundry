use lockfile_resolver::{compare_fingerprints, resolve, Lockfile, ResolveError, ResolveRequest};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Command {
    Resolve {
        #[serde(flatten)]
        request: ResolveRequest,
    },
    InspectConflict {
        error: ResolveError,
    },
    Compare {
        left: Lockfile,
        right: Lockfile,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let command: Command = serde_json::from_str(&line)?;
        let output = match command {
            Command::Resolve { request } => match resolve(&request) {
                Ok(lockfile) => serde_json::to_value(lockfile)?,
                Err(error) => serde_json::to_value(error)?,
            },
            Command::InspectConflict { error } => serde_json::to_value(error)?,
            Command::Compare { left, right } => serde_json::json!({
                "equal": compare_fingerprints(&left, &right),
                "left": left.fingerprint,
                "right": right.fingerprint,
            }),
        };
        println!("{}", serde_json::to_string(&output)?);
    }
    Ok(())
}
