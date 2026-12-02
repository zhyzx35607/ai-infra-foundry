use clap::Parser;
use sorted_run_merger::{merge_runs, MergeOptions};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Merge sorted framed key/value runs with bounded memory")]
struct Args {
    #[arg(required = true, num_args = 1..)]
    inputs: Vec<PathBuf>,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long, default_value_t = 8 * 1024 * 1024)]
    memory_bytes: usize,
    #[arg(long, default_value_t = 16 * 1024 * 1024)]
    max_frame_bytes: usize,
    #[arg(long)]
    suppress_tombstones: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("sorted-run-merger: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let stats = merge_runs(
        &args.inputs,
        args.output,
        &MergeOptions {
            memory_limit_bytes: args.memory_bytes,
            max_frame_bytes: args.max_frame_bytes,
            suppress_tombstones: args.suppress_tombstones,
        },
    )?;
    println!(
        "input_records={} output_records={} peak_buffered_records={} elapsed_micros={}",
        stats.input_records,
        stats.output_records,
        stats.peak_buffered_records,
        stats.elapsed_micros
    );
    Ok(())
}
