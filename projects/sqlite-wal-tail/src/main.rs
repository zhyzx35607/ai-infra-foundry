use sqlite_wal_tail::{analyze, Limits};
use std::env;
use std::error::Error;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

const DEFAULT_MAX_INPUT: u64 = 512 * 1024 * 1024;
const DEFAULT_MAX_FRAMES: u64 = 10_000_000;

#[derive(Clone, Copy)]
enum Format {
    Json,
    Text,
}

struct Options {
    path: PathBuf,
    format: Format,
    max_input_bytes: u64,
    max_frames: u64,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("sqlite-wal-tail: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = parse_args()?;
    let file = File::open(&options.path)?;
    let file_len = file.metadata()?.len();
    if file_len > options.max_input_bytes {
        return Err(format!(
            "input is {file_len} bytes, exceeding --max-input-bytes ({})",
            options.max_input_bytes
        )
        .into());
    }
    let capacity =
        usize::try_from(file_len).map_err(|_| "input length does not fit memory address space")?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(options.max_input_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > options.max_input_bytes {
        return Err("input exceeded --max-input-bytes while being read".into());
    }
    let report = analyze(
        &bytes,
        Limits {
            max_input_bytes: options.max_input_bytes,
            max_frames: options.max_frames,
        },
    )?;
    match options.format {
        Format::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        Format::Text => println!("{}", report.to_text()),
    }
    Ok(())
}

fn parse_args() -> Result<Options, Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let mut path = None;
    let mut format = Format::Text;
    let mut max_input_bytes = DEFAULT_MAX_INPUT;
    let mut max_frames = DEFAULT_MAX_FRAMES;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("Usage: sqlite-wal-tail [OPTIONS] WAL_FILE\n\nOptions:\n  --format text|json          Output format (default: text)\n  --max-input-bytes N         Maximum WAL size to read (default: {DEFAULT_MAX_INPUT})\n  --max-frames N              Maximum frames to analyze (default: {DEFAULT_MAX_FRAMES})\n  -h, --help                  Show this help");
                std::process::exit(0);
            }
            "--format" => {
                format = match args.next().as_deref() {
                    Some("text") => Format::Text,
                    Some("json") => Format::Json,
                    Some(_) => return Err("--format must be text or json".into()),
                    None => return Err("--format requires a value".into()),
                };
            }
            "--max-input-bytes" => {
                max_input_bytes = parse_value(args.next(), "--max-input-bytes")?;
            }
            "--max-frames" => max_frames = parse_value(args.next(), "--max-frames")?,
            value if value.starts_with('-') => {
                return Err(format!("unknown option: {value}").into())
            }
            value => {
                if path.replace(PathBuf::from(value)).is_some() {
                    return Err("exactly one WAL_FILE must be supplied".into());
                }
            }
        }
    }
    Ok(Options {
        path: path.ok_or("missing WAL_FILE (use --help for usage)")?,
        format,
        max_input_bytes,
        max_frames,
    })
}

fn parse_value(value: Option<String>, option: &str) -> Result<u64, Box<dyn Error>> {
    Ok(value
        .ok_or_else(|| format!("{option} requires a value"))?
        .parse()?)
}
