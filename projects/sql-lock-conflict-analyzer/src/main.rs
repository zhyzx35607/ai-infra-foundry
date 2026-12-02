use sql_lock_conflict_analyzer::{analyze, parse_trace, DEFAULT_MAX_BYTES, DEFAULT_MAX_EVENTS};
use std::{fs, io::{self, Read}};

fn run() -> Result<(), String> {
    let mut max_bytes = DEFAULT_MAX_BYTES;
    let mut max_events = DEFAULT_MAX_EVENTS;
    let mut path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-bytes" => max_bytes = args.next().ok_or("--max-bytes requires a number")?.parse().map_err(|_| "invalid --max-bytes")?,
            "--max-events" => max_events = args.next().ok_or("--max-events requires a number")?.parse().map_err(|_| "invalid --max-events")?,
            "-h" | "--help" => { println!("usage: sql-lock-conflict-analyzer [--max-bytes N] [--max-events N] TRACE.jsonl\nUse - for stdin. Output is one JSON object."); return Ok(()); }
            value if path.is_none() => path = Some(value.to_owned()),
            _ => return Err("unexpected argument".into()),
        }
    }
    let path = path.ok_or("usage: sql-lock-conflict-analyzer [--max-bytes N] [--max-events N] TRACE.jsonl")?;
    let input = if path == "-" {
        let mut bytes = Vec::new(); io::stdin().take(max_bytes.saturating_add(1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > max_bytes { return Err(format!("input exceeds {max_bytes} bytes")); }
        String::from_utf8(bytes).map_err(|e| format!("input is not UTF-8: {e}"))?
    } else {
        let metadata = fs::metadata(&path).map_err(|e| format!("cannot inspect {path}: {e}"))?;
        if metadata.len() > max_bytes as u64 { return Err(format!("input exceeds {max_bytes} bytes")); }
        fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?
    };
    let trace = parse_trace(&input, max_bytes, max_events)?;
    println!("{}", serde_json::to_string(&analyze(&trace)).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
