use clap::Parser;
use incremental_view_maintainer::{Engine, Event};
use std::io::{self, BufRead, Write};

#[derive(Parser)]
#[command(about = "Maintain grouped aggregates and equijoins from bounded JSONL deltas")]
struct Args {
    #[arg(long, default_value_t=16*1024*1024)]
    max_line_bytes: usize,
}

fn main() {
    let args = Args::parse();
    if args.max_line_bytes == 0 || args.max_line_bytes > 64 * 1024 * 1024 {
        eprintln!("max-line-bytes must be between 1 and 67108864");
        std::process::exit(2);
    }
    let stdin = io::stdin();
    let mut engine = Engine::default();
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (index, line) in stdin.lock().lines().enumerate() {
        let line = match line {
            Ok(x) => x,
            Err(e) => {
                eprintln!("input error: {e}");
                std::process::exit(1)
            }
        };
        if line.len() > args.max_line_bytes {
            eprintln!("line {} exceeds limit", index + 1);
            std::process::exit(1)
        }
        if line.trim().is_empty() {
            continue;
        }
        let result = serde_json::from_str::<Event>(&line)
            .map_err(|e| e.to_string())
            .and_then(|event| engine.apply(event).map_err(|e| e.to_string()));
        match result {
            Ok(snapshot) => {
                if serde_json::to_writer(&mut output, &snapshot).is_err()
                    || writeln!(&mut output).is_err()
                {
                    eprintln!("output error");
                    std::process::exit(1)
                }
            }
            Err(e) => {
                eprintln!("line {}: {e}", index + 1);
                std::process::exit(1)
            }
        }
    }
}
