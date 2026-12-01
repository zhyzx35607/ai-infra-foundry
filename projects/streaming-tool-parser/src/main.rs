use serde::Deserialize;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::time::Instant;
use streaming_tool_parser::{Decoder, Limits};

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Text { data: String },
    Bytes { bytes: Vec<u8> },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("bench") => {
            if args.next().is_some() {
                return Err("usage: streaming-tool-parser bench".into());
            }
            bench()
        }
        Some("replay") => {
            let path = args
                .next()
                .ok_or("usage: streaming-tool-parser replay <file.jsonl>")?;
            if args.next().is_some() {
                return Err("usage: streaming-tool-parser replay <file.jsonl>".into());
            }
            replay(BufReader::new(File::open(path)?))
        }
        Some(path) => {
            if args.next().is_some() {
                return Err(
                    "usage: streaming-tool-parser [file.jsonl] | replay <file.jsonl> | bench"
                        .into(),
                );
            }
            replay(BufReader::new(File::open(path)?))
        }
        None => replay(BufReader::new(io::stdin())),
    }
}

fn replay(reader: impl BufRead) -> Result<(), Box<dyn std::error::Error>> {
    for (line_number, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: Input = serde_json::from_str(&line)?;
        let bytes = match input {
            Input::Text { data } => data.into_bytes(),
            Input::Bytes { bytes } => bytes,
        };
        let mut decoder = Decoder::new(Limits::default());
        let mut events = decoder.feed(&bytes)?;
        events.extend(decoder.finish()?);
        for event in events {
            println!("{}", serde_json::to_string(&event)?);
        }
        for diagnostic in decoder.diagnostics() {
            eprintln!(
                "line {}: {}",
                line_number + 1,
                serde_json::to_string(diagnostic)?
            );
        }
    }
    Ok(())
}

fn bench() -> Result<(), Box<dyn std::error::Error>> {
    let stream =
        br#"prefix <tool_call>{"name":"sum","arguments":{"a":1,"b":2}}</tool_call> suffix"#;
    let rounds = 20_000usize;
    let started = Instant::now();
    let mut event_count = 0usize;
    let mut peak_buffered_bytes = 0usize;
    for seed in 0..rounds {
        let mut decoder = Decoder::new(Limits::default());
        let mut offset = 0usize;
        let mut state = seed as u64 + 1;
        while offset < stream.len() {
            state = state
                .wrapping_mul(2862933555777941757)
                .wrapping_add(3037000493);
            let size = ((state >> 32) as usize % 11 + 1).min(stream.len() - offset);
            event_count += decoder.feed(&stream[offset..offset + size])?.len();
            peak_buffered_bytes = peak_buffered_bytes.max(decoder.buffered_bytes());
            offset += size;
        }
        event_count += decoder.finish()?.len();
    }
    let elapsed = started.elapsed();
    let bytes = stream.len() * rounds;
    let metrics = serde_json::json!({
        "seed_range": [0, rounds],
        "bytes": bytes,
        "seconds": elapsed.as_secs_f64(),
        "bytes_per_second": bytes as f64 / elapsed.as_secs_f64(),
        "peak_buffered_bytes": peak_buffered_bytes,
        "event_count": event_count,
    });
    println!("{metrics}");
    Ok(())
}
