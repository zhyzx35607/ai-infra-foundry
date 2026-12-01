use clap::{Parser, Subcommand};
use model_weight_diff::{
    CompareOptions, benchmark, compare, human_report, inventory, write_fixture,
};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "model-weight-diff",
    about = "Bounded-memory safetensors checkpoint comparison"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Compare {
        before: PathBuf,
        after: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        sample_elements: Option<u64>,
        #[arg(long, default_value_t = 64 * 1024 * 1024)]
        byte_limit: u64,
        #[arg(long, default_value_t = 0.0)]
        abs_tolerance: f64,
        #[arg(long, default_value_t = 0.0)]
        rel_tolerance: f64,
    },
    Fixture {
        directory: PathBuf,
    },
    Benchmark {
        output: PathBuf,
        #[arg(long, default_value_t = 1000)]
        tensors: usize,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Compare {
            before,
            after,
            json,
            sample_elements,
            byte_limit,
            abs_tolerance,
            rel_tolerance,
        } => {
            let left = inventory(before)?;
            let right = inventory(after)?;
            let report = compare(
                &left,
                &right,
                CompareOptions {
                    sample_elements,
                    byte_limit,
                    absolute_tolerance: abs_tolerance,
                    relative_tolerance: rel_tolerance,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", human_report(&report));
            }
        }
        Command::Fixture { directory } => {
            std::fs::create_dir_all(&directory)?;
            write_fixture(directory.join("before.safetensors"), 0)?;
            write_fixture(directory.join("after.safetensors"), 1)?;
            println!("wrote {}", directory.display());
        }
        Command::Benchmark { output, tensors } => {
            let start = Instant::now();
            let (found, bytes) = benchmark(tensors, &output)?;
            let elapsed = start.elapsed();
            let throughput = if elapsed.as_secs_f64() == 0.0 {
                0.0
            } else {
                bytes as f64 / elapsed.as_secs_f64()
            };
            println!(
                "{{\"tensors\":{found},\"payload_bytes\":{bytes},\"elapsed_ms\":{},\"scan_bytes_per_second\":{throughput:.3},\"estimated_inventory_working_set_bytes\":{}}}",
                elapsed.as_millis(),
                found * 128
            );
        }
    }
    Ok(())
}
