use llm_stream_protocol::{replay_chunks, Limits};
use std::io::{self, Read};

fn main() {
    if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("usage: llm-stream-replay FILE [--chunk-size N]")?;
    let mut chunk_size = 4096;
    while let Some(arg) = args.next() {
        if arg == "--chunk-size" { chunk_size = args.next().ok_or("--chunk-size requires a value")?.parse()?; }
        else { return Err(format!("unknown argument {arg}").into()); }
    }
    let mut input = Vec::new();
    if path == "-" { io::stdin().take(64 * 1024 * 1024 + 1).read_to_end(&mut input)?; }
    else { std::fs::File::open(path)?.take(64 * 1024 * 1024 + 1).read_to_end(&mut input)?; }
    if input.len() > 64 * 1024 * 1024 { return Err("input exceeds 64 MiB limit".into()); }
    let result = replay_chunks(&input, chunk_size, Limits::default());
    serde_json::to_writer(io::stdout().lock(), &result)?;
    println!();
    Ok(())
}
