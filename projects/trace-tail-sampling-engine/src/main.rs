use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use trace_tail_sampling_engine::{compare, read_jsonl, ComparisonConfig, DEFAULT_MAX_LINE_BYTES};

struct Args {
    input: PathBuf,
    config: PathBuf,
    max_line_bytes: usize,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut positional = Vec::new();
        let mut max_line_bytes = DEFAULT_MAX_LINE_BYTES;
        let mut args = env::args().skip(1);
        while let Some(argument) = args.next() {
            if argument == "--max-line-bytes" {
                let value = args.next().ok_or("--max-line-bytes needs a value")?;
                max_line_bytes = value
                    .parse()
                    .map_err(|_| "--max-line-bytes must be an integer")?;
            } else if argument == "--help" || argument == "-h" {
                println!("Compare deterministic trace tail-sampling policies over bounded JSONL input\n\nUSAGE:\n  trace-tail-sampling-engine [--max-line-bytes BYTES] <INPUT.jsonl> <POLICY.json>");
                std::process::exit(0);
            } else if argument.starts_with('-') {
                return Err(format!("unknown option {argument}"));
            } else {
                positional.push(argument);
            }
        }
        if positional.len() != 2 {
            return Err("expected INPUT.jsonl and POLICY.json".into());
        }
        Ok(Self {
            input: positional.remove(0).into(),
            config: positional.remove(0).into(),
            max_line_bytes,
        })
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("trace-tail-sampling-engine: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse().map_err(io::Error::other)?;
    if args.max_line_bytes == 0 {
        return Err("--max-line-bytes must be positive".into());
    }
    let config: ComparisonConfig = serde_json::from_reader(File::open(args.config)?)?;
    let input = read_jsonl(BufReader::new(File::open(args.input)?), args.max_line_bytes)?;
    let report = compare(&input.spans, &config).map_err(io::Error::other)?;
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    serde_json::to_writer(&mut output, &report)?;
    output.write_all(b"\n")?;
    output.flush()?;
    for diagnostic in input.diagnostics {
        eprintln!("line {}: {}", diagnostic.line, diagnostic.message);
    }
    Ok(())
}
