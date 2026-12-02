use pg_wire_session_inspector::{inspect, Limits};
use std::env;
use std::fs::File;
use std::io::{self, Read};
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
    let report = inspect(JsonlCapture::new(reader, direction), limits).map_err(|e| e.to_string())?;
    for message in report.messages { println!("{}", serde_json::json!({"type":"message", "message":message})); }
    for diagnostic in report.diagnostics { println!("{}", serde_json::json!({"type":"diagnostic", "diagnostic":diagnostic})); }
    println!("{}", serde_json::json!({"type":"summary", "schema_version":report.schema_version, "bytes_seen":report.bytes_seen, "bytes_retained_peak":report.bytes_retained_peak, "final_state":report.final_state}));
    Ok(())
}

struct JsonlCapture<R> { reader: R, direction: String, buffer: Vec<u8> }
impl<R: Read> JsonlCapture<R> { fn new(reader: R, direction: String) -> Self { Self { reader, direction, buffer: Vec::new() } } }
impl<R: Read> Read for JsonlCapture<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.buffer.is_empty() { let count = out.len().min(self.buffer.len()); out[..count].copy_from_slice(&self.buffer[..count]); self.buffer.drain(..count); return Ok(count); }
            let mut line = Vec::new(); let mut byte = [0u8; 1];
            loop { let n = self.reader.read(&mut byte)?; if n == 0 { if line.is_empty() { return Ok(0); } break; }
                if byte[0] == b'\n' { break; } line.push(byte[0]); }
            let value: serde_json::Value = serde_json::from_slice(&line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if let Some(dir) = value.get("direction").and_then(serde_json::Value::as_str) { self.direction = dir.to_string(); }
            let encoded = value.get("data").and_then(serde_json::Value::as_str).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "each JSONL line requires base64 data"))?;
            self.buffer = decode_base64(encoded).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid base64 capture data"))?;
        }
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut accumulator = 0u32; let mut bits = 0u8;
    for byte in input.bytes() {
        if byte == b'=' { break; }
        let value = match byte { b'A'..=b'Z' => byte - b'A', b'a'..=b'z' => byte - b'a' + 26, b'0'..=b'9' => byte - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None };
        accumulator = (accumulator << 6) | u32::from(value); bits += 6;
        if bits >= 8 { bits -= 8; out.push((accumulator >> bits) as u8); }
    }
    Some(out)
}

fn main() -> ExitCode { match run() { Ok(()) => ExitCode::SUCCESS, Err(error) => { eprintln!("{error}"); ExitCode::FAILURE } } }
