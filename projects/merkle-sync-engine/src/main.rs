use clap::{Parser, Subcommand};
use merkle_sync_engine::{
    apply_patch, compare, ingest_jsonl, read_manifest, write_manifest, Limits, Manifest, PatchPlan,
};
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Build, compare, and apply versioned Merkle dataset manifests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Build {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, default_value_t = 16)]
        fanout: usize,
    },
    Compare {
        source: PathBuf,
        target: PathBuf,
        output: Option<PathBuf>,
    },
    Apply {
        source: PathBuf,
        patch: PathBuf,
        output: PathBuf,
    },
    Inspect {
        manifest: PathBuf,
    },
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Build {
            input,
            output,
            fanout,
        } => {
            let manifest = ingest_jsonl(
                BufReader::new(File::open(input)?),
                fanout,
                &Limits::default(),
            )?;
            write_manifest(BufWriter::new(File::create(output)?), &manifest)?;
            println!(
                "{{\"root\":\"{}\",\"records\":{}}}",
                manifest.root, manifest.count
            );
        }
        Command::Compare {
            source,
            target,
            output,
        } => {
            let a = read_manifest(BufReader::new(File::open(source)?))?;
            let b = read_manifest(BufReader::new(File::open(target)?))?;
            let plan = compare(&a, &b)?;
            if let Some(path) = output {
                serde_json::to_writer_pretty(BufWriter::new(File::create(path)?), &plan)?;
            } else {
                serde_json::to_writer_pretty(std::io::stdout(), &plan)?;
                println!();
            }
        }
        Command::Apply {
            source,
            patch,
            output,
        } => {
            let a = read_manifest(BufReader::new(File::open(source)?))?;
            let patch: PatchPlan = serde_json::from_reader(BufReader::new(File::open(patch)?))?;
            let result = apply_patch(&a, &patch)?;
            write_manifest(BufWriter::new(File::create(output)?), &result)?;
            println!(
                "{{\"root\":\"{}\",\"records\":{}}}",
                result.root, result.count
            );
        }
        Command::Inspect { manifest } => {
            let m: Manifest = read_manifest(BufReader::new(File::open(manifest)?))?;
            println!(
                "{{\"version\":{},\"fanout\":{},\"records\":{},\"root\":\"{}\",\"levels\":{}}}",
                m.version,
                m.fanout,
                m.count,
                m.root,
                m.levels.len()
            );
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!(
            "{{\"error\":\"{}\"}}",
            error.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        std::process::exit(2);
    }
}
