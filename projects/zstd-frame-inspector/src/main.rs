use std::{
    env,
    fs::File,
    io::{self, Read},
    process::ExitCode,
};
use zstd_frame_inspector::{inspect, Limits};
fn run() -> Result<(), String> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 2 {
        return Err("usage: zstd-frame-inspector <file|-> [--max-bytes N] [--max-frames N]".into());
    }
    let path = &a[1];
    let mut l = Limits::default();
    let mut i = 2;
    while i < a.len() {
        if i + 1 >= a.len() {
            return Err(format!("missing value for {}", a[i]));
        }
        let n = a[i + 1]
            .parse::<usize>()
            .map_err(|_| format!("invalid value for {}", a[i]))?;
        match a[i].as_str() {
            "--max-bytes" => l.max_bytes = n,
            "--max-frames" => l.max_frames = n,
            _ => return Err(format!("unknown option {}", a[i])),
        }
        i += 2;
    }
    let mut input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| e.to_string())?)
    };
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    let cap = l.max_bytes.saturating_add(1);
    while bytes.len() < cap {
        let take = buf.len().min(cap - bytes.len());
        let n = input.read(&mut buf[..take]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let report = inspect(&bytes, l);
    println!("{}", report.to_json());
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
