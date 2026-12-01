use llm_router_replay::{compare, parse_policy, parse_requests, replay};
use std::fs;
use std::io::{self, Read, Write};

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REQUESTS: usize = 1_000_000;

fn main() {
    if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or("usage: llm-router-replay replay|compare --policy FILE --requests FILE")?;
    let mut policy_path = None; let mut before_path = None; let mut requests_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--policy" => policy_path = Some(args.next().ok_or("--policy needs a path")?),
            "--before" => before_path = Some(args.next().ok_or("--before needs a path")?),
            "--requests" => requests_path = Some(args.next().ok_or("--requests needs a path")?),
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let requests_text = match requests_path.as_deref() { Some(path) => read_bounded(path)?, None => read_stdin_bounded()? };
    let requests = parse_requests(&requests_text, MAX_REQUESTS)?;
    let stdout = io::stdout(); let mut out = stdout.lock();
    match command.as_str() {
        "replay" => {
            let policy_path = policy_path.ok_or("replay requires --policy FILE")?;
            let policy = parse_policy(&read_bounded(&policy_path)?)?;
            serde_json::to_writer(&mut out, &replay(&policy, &requests)?)?; writeln!(out)?;
        }
        "compare" => {
            let before_path = before_path.ok_or("compare requires --before FILE")?;
            let policy_path = policy_path.ok_or("compare requires --policy FILE")?;
            let before = parse_policy(&read_bounded(&before_path)?)?;
            let after = parse_policy(&read_bounded(&policy_path)?)?;
            serde_json::to_writer(&mut out, &compare(&before, &after, &requests)?)?; writeln!(out)?;
        }
        _ => return Err(format!("unknown command {command:?}; expected replay or compare").into()),
    }
    Ok(())
}

fn read_bounded(path: &str) -> io::Result<String> {
    let file = fs::File::open(path)?; let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "input exceeds 64 MiB limit")); }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn read_stdin_bounded() -> io::Result<String> {
    let mut bytes = Vec::new(); io::stdin().take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "stdin exceeds 64 MiB limit")); }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
