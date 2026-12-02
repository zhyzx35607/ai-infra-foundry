use mvcc_anomaly_explorer::{analyze, parse_jsonl, DEFAULT_MAX_BYTES, DEFAULT_MAX_SCHEDULES};
use std::{fs, io::{self, Read}};
fn run() -> Result<(), String> {
    let (mut max_bytes, mut max_schedules, mut path) = (DEFAULT_MAX_BYTES, DEFAULT_MAX_SCHEDULES, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() { match arg.as_str() {
        "--max-bytes" => max_bytes = args.next().ok_or("--max-bytes requires a number")?.parse().map_err(|_| "invalid --max-bytes")?,
        "--max-schedules" => max_schedules = args.next().ok_or("--max-schedules requires a number")?.parse().map_err(|_| "invalid --max-schedules")?,
        "-h" | "--help" => { println!("usage: mvcc-anomaly-explorer [--max-bytes N] [--max-schedules N] INPUT.jsonl\nUse - for stdin. One JSON finding object is emitted per schedule."); return Ok(()); }
        value if path.is_none() => path = Some(value.to_owned()),
        _ => return Err("unexpected argument".into()),
    }}
    let path = path.ok_or("usage: mvcc-anomaly-explorer [--max-bytes N] [--max-schedules N] INPUT.jsonl")?;
    let input = if path == "-" { let mut bytes = Vec::new(); io::stdin().take(max_bytes.saturating_add(1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?; if bytes.len() > max_bytes { return Err(format!("input exceeds {max_bytes} bytes")); } String::from_utf8(bytes).map_err(|e| format!("input is not UTF-8: {e}"))? } else { let metadata = fs::metadata(&path).map_err(|e| format!("cannot inspect {path}: {e}"))?; if metadata.len() > max_bytes as u64 { return Err(format!("input exceeds {max_bytes} bytes")); } fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))? };
    for schedule in parse_jsonl(&input, max_bytes, max_schedules)? { println!("{}", serde_json::to_string(&analyze(&schedule)?).map_err(|e| e.to_string())?); }
    Ok(())
}
fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
