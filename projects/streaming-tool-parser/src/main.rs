use serde::Deserialize;
use std::io::{self, BufRead};
use std::time::Instant;
use streaming_tool_parser::{Decoder, Event, Limits};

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
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("bench") {
        return bench();
    }
    for line in io::stdin().lock().lines() {
        let input: Input = serde_json::from_str(&line?)?;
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
            eprintln!("{}", serde_json::to_string(diagnostic)?);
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
    let mut peak = 0usize;
    for seed in 0..rounds {
        let mut decoder = Decoder::new(Limits::default());
        let mut offset = 0usize;
        let mut state = seed as u64 + 1;
        while offset < stream.len() {
            state = state
                .wrapping_mul(2862933555777941757)
                .wrapping_add(3037000493);
            let size = ((state >> 32) as usize % 11 + 1).min(stream.len() - offset);
            let events = decoder.feed(&stream[offset..offset + size])?;
            event_count += events.len();
            peak = peak.max(decoder.buffered_bytes());
            offset += size;
        }
        event_count += decoder.finish()?.len();
    }
    let elapsed = started.elapsed();
    let bytes = stream.len() * rounds;
    println!("{{\"seed_range\":[0,{rounds}],\"bytes\":{bytes},\"seconds\":{:.6},\"bytes_per_second\":{:.0},\"peak_buffered_bytes\":{peak},\"event_count\":{event_count}}}", elapsed.as_secs_f64(), bytes as f64 / elapsed.as_secs_f64());
    let _ = Event::Text {
        text: String::new(),
    };
    Ok(())
}
