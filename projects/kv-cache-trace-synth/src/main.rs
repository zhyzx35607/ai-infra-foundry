use clap::{Parser, Subcommand};
use kv_cache_trace_synth::{
    schema::{Model, Workload},
    simulate,
};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(about = "Generate seeded synthetic KV-cache allocation traces")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Generate {
        #[arg(long)]
        model: PathBuf,
        #[arg(long)]
        workload: PathBuf,
        #[arg(long)]
        seed: Option<u64>,
        #[arg(long)]
        capacity_bytes: u64,
        #[arg(long)]
        output: PathBuf,
    },
    Sweep {
        #[arg(long)]
        model: PathBuf,
        #[arg(long)]
        workload: PathBuf,
        #[arg(long)]
        seed: Option<u64>,
        #[arg(long, value_delimiter = ',')]
        capacities_bytes: Vec<u64>,
        #[arg(long)]
        output_dir: PathBuf,
    },
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn run(
    model_path: &Path,
    workload_path: &Path,
    seed: Option<u64>,
    capacity: u64,
    output: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let model: Model = read_json(model_path)?;
    let mut workload: Workload = read_json(workload_path)?;
    if let Some(seed) = seed {
        workload.seed = seed;
    }
    let trace = simulate(&model, &workload, capacity)?;
    let mut writer = BufWriter::new(File::create(output)?);
    for event in &trace.events {
        serde_json::to_writer(&mut writer, event)?;
        writer.write_all(b"\n")?;
    }
    serde_json::to_writer(&mut writer, &trace.summary)?;
    writer.write_all(b"\n")?;
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Generate {
            model,
            workload,
            seed,
            capacity_bytes,
            output,
        } => run(&model, &workload, seed, capacity_bytes, output)?,
        Command::Sweep {
            model,
            workload,
            seed,
            capacities_bytes,
            output_dir,
        } => {
            if capacities_bytes.is_empty() {
                return Err("at least one capacity is required".into());
            }
            fs::create_dir_all(&output_dir)?;
            for capacity in capacities_bytes {
                run(
                    &model,
                    &workload,
                    seed,
                    capacity,
                    output_dir.join(format!("capacity-{capacity}.jsonl")),
                )?;
            }
        }
    }
    Ok(())
}
