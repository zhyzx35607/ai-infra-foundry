use checkpoint_delta_transfer::{manifest_file, plan, verify, ChunkingConfig, Limits, Manifest};
use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "checkpoint-delta",
    about = "Plan and verify streaming checkpoint delta transfers"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Manifest {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, default_value_t = 16384)]
        min: u32,
        #[arg(long, default_value_t = 65536)]
        average: u32,
        #[arg(long, default_value_t = 262144)]
        max: u32,
    },
    Plan {
        source: PathBuf,
        destination: PathBuf,
    },
    Verify {
        input: PathBuf,
        manifest: PathBuf,
    },
}
fn read_manifest(path: &PathBuf) -> Result<Manifest, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let m: Manifest = serde_json::from_reader(BufReader::new(file))?;
    Ok(m)
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Args::parse().command {
        Command::Manifest {
            input,
            output,
            min,
            average,
            max,
        } => {
            let m = manifest_file(
                &input,
                ChunkingConfig { min, average, max },
                Limits::default(),
            )?;
            let f = File::create(output)?;
            serde_json::to_writer_pretty(f, &m)?;
        }
        Command::Plan {
            source,
            destination,
        } => {
            let p = plan(
                &read_manifest(&source)?,
                &read_manifest(&destination)?,
                Limits::default(),
            )?;
            serde_json::to_writer_pretty(io::stdout().lock(), &p)?;
            io::stdout().lock().write_all(b"\n")?;
        }
        Command::Verify { input, manifest } => {
            verify(
                BufReader::new(File::open(input)?),
                &read_manifest(&manifest)?,
                Limits::default(),
            )?;
            println!("verified");
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}
