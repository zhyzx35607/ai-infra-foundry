use clap::{Parser, Subcommand};
use std::{fs::File, io, path::PathBuf, process::ExitCode};
use wasm_memory_snapshot_diff::{
    canonical_json, diff, read_snapshot_header, write_snapshot, Limits, DEFAULT_PAGE_SIZE,
};

#[derive(Parser)]
#[command(
    name = "wasm-memory-snapshot-diff",
    about = "Compare bounded WebAssembly linear-memory snapshots"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Capture {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, default_value_t = 0)]
        memory_index: u32,
        #[arg(long, default_value_t = DEFAULT_PAGE_SIZE)]
        page_size: u64,
        #[arg(long, default_value_t = 1024 * 1024 * 1024)]
        max_snapshot_bytes: u64,
    },
    Diff {
        before: PathBuf,
        after: PathBuf,
        #[arg(long, default_value_t = 1024 * 1024 * 1024)]
        max_snapshot_bytes: u64,
        #[arg(long, default_value_t = 16 * 1024 * 1024)]
        max_page_size: u64,
        #[arg(long, default_value_t = 64 * 1024)]
        block_size: usize,
        #[arg(long, default_value_t = 0)]
        coalesce_gap: u64,
    },
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Capture {
            input,
            output,
            memory_index,
            page_size,
            max_snapshot_bytes,
        } => {
            let mut source = File::open(input)?;
            let mut destination = File::create(output)?;
            write_snapshot(
                &mut destination,
                memory_index,
                page_size,
                &mut source,
                max_snapshot_bytes,
            )?;
        }
        Command::Diff {
            before,
            after,
            max_snapshot_bytes,
            max_page_size,
            block_size,
            coalesce_gap,
        } => {
            let limits = Limits {
                max_snapshot_bytes,
                max_page_size,
                block_size,
                coalesce_gap,
            };
            let mut before_file = io::BufReader::new(File::open(before)?);
            let mut after_file = io::BufReader::new(File::open(after)?);
            let left = read_snapshot_header(&mut before_file, &limits)?;
            let right = read_snapshot_header(&mut after_file, &limits)?;
            let result = diff(&left, &mut before_file, &right, &mut after_file, &limits)?;
            println!("{}", canonical_json(&result)?);
        }
    }
    Ok(())
}
