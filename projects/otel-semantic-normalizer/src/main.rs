use otel_semantic_normalizer::{diagnostics_json, read_migration, summarize, transform_jsonl};
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;

struct Args {
    migration: PathBuf,
    input: PathBuf,
    output: Option<PathBuf>,
    diagnostics: Option<PathBuf>,
    dry_run: bool,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut migration = None;
        let mut input = None;
        let mut output = None;
        let mut diagnostics = None;
        let mut dry_run = false;
        let mut arguments = std::env::args().skip(1);
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--migration" => migration = arguments.next().map(PathBuf::from),
                "--input" => input = arguments.next().map(PathBuf::from),
                "--output" => output = arguments.next().map(PathBuf::from),
                "--diagnostics" => diagnostics = arguments.next().map(PathBuf::from),
                "--dry-run" => dry_run = true,
                "--help" | "-h" => return Err("usage: otel-semantic-normalizer --migration FILE --input FILE [--output FILE] [--diagnostics FILE] [--dry-run]".into()),
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(Self {
            migration: migration.ok_or("--migration is required")?,
            input: input.ok_or("--input is required")?,
            output,
            diagnostics,
            dry_run,
        })
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse().map_err(io::Error::other)?;
    let migration = read_migration(BufReader::new(File::open(args.migration)?))?;
    let input = BufReader::new(File::open(args.input)?);
    let mut output: Box<dyn io::Write> = if args.dry_run { Box::new(io::sink()) } else if let Some(path) = args.output { Box::new(BufWriter::new(File::create(path)?)) } else { Box::new(io::stdout().lock()) };
    let (count, diagnostics) = transform_jsonl(input, &mut output, &migration)?;
    output.flush()?;
    let summary = serde_json::json!({"spans": count, "diagnostics": summarize(&diagnostics), "source_version": migration.source.version, "target_version": migration.target.version});
    eprintln!("{}", serde_json::to_string_pretty(&summary)?);
    if let Some(path) = args.diagnostics { std::fs::write(path, diagnostics_json(&diagnostics)?)?; }
    Ok(())
}
fn main() { if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); } }
