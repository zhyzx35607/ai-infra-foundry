use grpc_frame_inspector::{inspect, synthetic_frame, Limits};
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;

fn usage() -> &'static str {
    "Usage:\n  grpc-frame-inspector inspect <file|-> [--max-frame BYTES] [--max-stream BYTES] [--retain BYTES]\n  grpc-frame-inspector generate <output> [--compressed] <payload-file|->"
}

fn number(value: Option<&String>, option: &str) -> Result<u64, String> {
    value.ok_or_else(|| format!("missing value for {option}"))?.parse().map_err(|_| format!("invalid integer for {option}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("inspect") => {
            let path = args.get(2).ok_or_else(|| usage().to_string())?;
            let mut limits = Limits::default();
            let mut i = 3;
            while i < args.len() {
                let value = number(args.get(i + 1), &args[i])?;
                match args[i].as_str() {
                    "--max-frame" => limits.max_frame_bytes = u32::try_from(value).map_err(|_| "max frame exceeds u32".to_string())?,
                    "--max-stream" => limits.max_stream_bytes = value,
                    "--retain" => limits.max_retained_bytes = usize::try_from(value).map_err(|_| "retain exceeds usize".to_string())?,
                    _ => return Err(format!("unknown option {}\n{}", args[i], usage())),
                }
                i += 2;
            }
            let input: Box<dyn Read> = if path == "-" { Box::new(io::stdin()) } else { Box::new(File::open(path).map_err(|e| e.to_string())?) };
            let report = inspect(input, limits).map_err(|e| e.to_string())?;
            println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            Ok(())
        }
        Some("generate") => {
            if args.len() < 4 { return Err(usage().to_string()); }
            let output = &args[2];
            let (compressed, payload_path) = if args[3] == "--compressed" {
                (true, args.get(4).ok_or_else(|| usage().to_string())?)
            } else { (false, &args[3]) };
            let mut payload = Vec::new();
            if payload_path == "-" { io::stdin().read_to_end(&mut payload).map_err(|e| e.to_string())?; }
            else { File::open(payload_path).map_err(|e| e.to_string())?.read_to_end(&mut payload).map_err(|e| e.to_string())?; }
            let frame = synthetic_frame(compressed, &payload).map_err(|e| e.to_string())?;
            if output == "-" { io::stdout().write_all(&frame).map_err(|e| e.to_string())?; }
            else { std::fs::write(output, frame).map_err(|e| e.to_string())?; }
            Ok(())
        }
        _ => Err(usage().to_string()),
    }
}

fn main() -> ExitCode {
    match run() { Ok(()) => ExitCode::SUCCESS, Err(message) => { eprintln!("{message}"); ExitCode::FAILURE } }
}
