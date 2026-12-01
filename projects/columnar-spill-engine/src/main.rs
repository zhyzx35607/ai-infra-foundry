use clap::{Parser, ValueEnum};
use columnar_spill_engine::{aggregate_batches, aggregate_with_spill, Batch, Column, Options};
use std::{error::Error, path::PathBuf, time::Instant};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Distribution {
    Uniform,
    Skewed,
}
#[derive(Parser)]
#[command(about = "Memory-bounded columnar aggregation with sorted spill and merge")]
struct Args {
    #[arg(long, default_value_t = 100_000)]
    rows: usize,
    #[arg(long, default_value_t = 10_000)]
    groups: usize,
    #[arg(long,default_value_t=1024*1024)]
    memory_bytes: usize,
    #[arg(long, value_enum, default_value = "uniform")]
    distribution: Distribution,
    #[arg(long)]
    temp_dir: Option<PathBuf>,
}
fn main() {
    if let Err(e) = run() {
        eprintln!("columnar-spill-engine: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn Error>> {
    let a = Args::parse();
    if a.groups == 0 {
        return Err("groups must be positive".into());
    }
    let mut keys = Vec::with_capacity(a.rows);
    let mut values = Vec::with_capacity(a.rows);
    for i in 0..a.rows {
        let key = match a.distribution {
            Distribution::Uniform => (i.wrapping_mul(2_654_435_761)) % a.groups,
            Distribution::Skewed => {
                if i % 10 < 8 {
                    0
                } else {
                    (i.wrapping_mul(2_654_435_761)) % a.groups
                }
            }
        };
        keys.push(key as i64);
        values.push((i % 17) as i64 - 8);
    }
    let batch = Batch {
        keys: Column::I64(keys),
        values: Column::I64(values),
    };
    let batches = vec![batch];
    let memory = Options::default();
    let start = Instant::now();
    let expected = aggregate_batches(&batches, &memory)?;
    let memory_time = start.elapsed();
    let mut options = Options {
        memory_limit: a.memory_bytes,
        ..Options::default()
    };
    if let Some(temp_dir) = a.temp_dir {
        options.temp_dir = temp_dir
    }
    let start = Instant::now();
    let (actual, stats) = aggregate_with_spill(&batches, &options)?;
    let spill_time = start.elapsed();
    if actual != expected {
        return Err("spill output differs from in-memory aggregation".into());
    }
    println!("distribution={:?} input_rows={} groups={} memory_us={} spill_us={} runs={} spill_bytes={} peak_accounted_bytes={} memory_limit={} equivalent=true",a.distribution,a.rows,actual.len(),memory_time.as_micros(),spill_time.as_micros(),stats.runs_created,stats.spill_bytes,stats.peak_accounted_bytes,options.memory_limit);
    Ok(())
}
