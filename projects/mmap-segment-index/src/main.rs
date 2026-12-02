use clap::{Parser, Subcommand};
use mmap_segment_index::{write_segment, Record, Segment, WriterConfig};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
};
#[derive(Parser)]
#[command(
    name = "mmap-segment",
    about = "Build, query, and inspect immutable sorted segments"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Build {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, default_value_t = 4096)]
        block_size: usize,
    },
    Get {
        segment: PathBuf,
        key: String,
    },
    Range {
        segment: PathBuf,
        start: String,
        end: String,
        #[arg(long, default_value_t = 1000)]
        limit: usize,
        #[arg(long)]
        reverse: bool,
    },
    Inspect {
        segment: PathBuf,
    },
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Build {
            input,
            output,
            block_size,
        } => {
            let reader = BufReader::new(File::open(input)?);
            let mut records = Vec::new();
            for line in reader.lines() {
                let line = line?;
                let (key, value) = line.split_once('\t').unwrap_or((&line, ""));
                records.push(Record {
                    key: key.as_bytes().to_vec(),
                    value: value.as_bytes().to_vec(),
                });
            }
            println!(
                "{}",
                serde_json::to_string(&write_segment(
                    output,
                    &records,
                    WriterConfig { block_size }
                )?)?
            );
        }
        Command::Get { segment, key } => {
            let seg = Segment::open(segment)?;
            match seg.get(key.as_bytes())? {
                Some(v) => println!("{}", String::from_utf8_lossy(&v)),
                None => std::process::exit(1),
            }
        }
        Command::Range {
            segment,
            start,
            end,
            limit,
            reverse,
        } => {
            let seg = Segment::open(segment)?;
            let bounds = start.into_bytes()..end.into_bytes();
            let rows = if reverse {
                seg.range_reverse(bounds, limit)?
            } else {
                seg.range(bounds, limit)?
            };
            for r in rows {
                println!(
                    "{}\t{}",
                    String::from_utf8_lossy(&r.key),
                    String::from_utf8_lossy(&r.value)
                );
            }
        }
        Command::Inspect { segment } => println!(
            "{}",
            serde_json::to_string_pretty(&Segment::open(segment)?.metadata())?
        ),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
