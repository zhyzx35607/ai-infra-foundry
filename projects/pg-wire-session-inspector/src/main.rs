use pg_wire_session_inspector::{Inspector, Limits};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::process::ExitCode;

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) != Some("inspect") || args.len() < 3 { return Err("Usage: pg-wire-session-inspector inspect <capture.jsonl|-> [--direction frontend|backend] [--max-frame N] [--max-stream N] [--max-messages N] [--retain N]".into()); }
    let path = &args[2];
    let mut limits = Limits::default();
    let mut direction = "frontend".to_string();
    let mut index = 3;
    while index < args.len() {
        let option = &args[index];
        let value = args.get(index + 1).ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--direction" => direction = value.clone(),
            "--max-frame" => limits.max_frame_bytes = value.parse().map_err(|_| "invalid --max-frame".to_string())?,
            "--max-stream" => limits.max_stream_bytes = value.parse().map_err(|_| "invalid --max-stream".to_string())?,
            "--max-messages" => limits.max_messages = value.parse().map_err(|_| "invalid --max-messages".to_string())?,
            "--retain" => limits.max_retained_bytes = value.parse().map_err(|_| "invalid --retain".to_string())?,
            _ => return Err(format!("unknown option {option}")),
        }
        index += 2;
    }
    if direction != "frontend" && direction != "backend" { return Err("--direction must be frontend or backend".into()); }
    let reader: Box<dyn Read> = if path == "-" { Box::new(io::stdin()) } else { Box::new(File::open(path).map_err(|e| e.to_string())?) };
    let report = inspect_jsonl(reader, direction, limits).map_err(|e| e.to_string())?;
    for message in report.messages { println!("{}", serde_json::json!({"type":"message", "message":message})); }
    for diagnostic in report.diagnostics { println!("{}", serde_json::json!({"type":"diagnostic", "diagnostic":diagnostic})); }
    println!("{}", serde_json::json!({"type":"summary", "schema_version":report.schema_version, "bytes_seen":report.bytes_seen, "bytes_retained_peak":report.bytes_retained_peak, "final_state":report.final_state}));
    Ok(())
}

fn inspect_jsonl<R: Read>(reader: R, default_direction: String, limits: Limits) -> io::Result<pg_wire_session_inspector::Report> {
    let mut lines = BufReader::new(reader).take(limits.max_stream_bytes.saturating_mul(2).saturating_add(1));
    let mut inspector = Inspector::new(limits);
    let mut line = Vec::new();
    loop {
        line.clear();
        let count = (&mut lines).read_until(b'\n', &mut line)?;
        if count == 0 { break; }
        if line.len() > limits.max_frame_bytes as usize * 2 + 4096 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "JSONL record exceeds configured input bound"));
        }
        let value: serde_json::Value = serde_json::from_slice(&line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let direction = value.get("direction").and_then(serde_json::Value::as_str).unwrap_or(&default_direction);
        let encoded = value.get("data").and_then(serde_json::Value::as_str).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "each JSONL line requires base64 data"))?;
        let decoded = decode_base64(encoded).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid base64 capture data"))?;
        inspector.feed_direction(direction, &decoded);
    }
    Ok(inspector.finish())
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    if input.len() % 4 != 0 { return None; }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut accumulator = 0u32; let mut bits = 0u8; let mut padding = false;
    for (index, byte) in input.bytes().enumerate() {
        if byte == b'=' { padding = true; if index < input.len().saturating_sub(2) { return None; } continue; }
        if padding { return None; }
        let value = match byte { b'A'..=b'Z' => byte - b'A', b'a'..=b'z' => byte - b'a' + 26, b'0'..=b'9' => byte - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None };
        accumulator = (accumulator << 6) | u32::from(value); bits += 6;
        if bits >= 8 { bits -= 8; out.push((accumulator >> bits) as u8); }
    }
    if input.ends_with("==") && bits != 4 || input.ends_with('=') && !input.ends_with("==") && bits != 2 { return None; }
    Some(out)
}

fn main() -> ExitCode { match run() { Ok(()) => ExitCode::SUCCESS, Err(error) => { eprintln!("{error}"); ExitCode::FAILURE } } }
