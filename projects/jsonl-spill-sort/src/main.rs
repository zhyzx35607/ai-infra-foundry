use clap::{Parser, ValueEnum};
use jsonl_spill_sort::{sort_jsonl, KeyType, MalformedPolicy, NullPolicy, SortOptions};
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum)]
enum TypeArg {
    String,
    Number,
    Bool,
}
#[derive(Clone, Copy, ValueEnum)]
enum NullArg {
    First,
    Last,
}
#[derive(Clone, Copy, ValueEnum)]
enum MalformedArg {
    Error,
    Skip,
}
#[derive(Parser)]
#[command(about = "Stable, bounded-memory external sorter for JSON Lines")]
struct Args {
    input: PathBuf,
    output: PathBuf,
    #[arg(long)]
    key: String,
    #[arg(long, value_enum, default_value = "string")]
    key_type: TypeArg,
    #[arg(long, default_value_t=8*1024*1024)]
    memory_bytes: usize,
    #[arg(long, default_value_t=1024*1024)]
    max_record_bytes: usize,
    #[arg(long, default_value_t=1024*1024*1024)]
    temp_disk_bytes: u64,
    #[arg(long, default_value_t = 32)]
    fan_in: usize,
    #[arg(long, value_enum, default_value = "last")]
    nulls: NullArg,
    #[arg(long, value_enum, default_value = "error")]
    malformed: MalformedArg,
    #[arg(long, default_value = "")]
    temp_dir: PathBuf,
}
fn main() {
    if let Err(e) = run() {
        eprintln!("jsonl-spill-sort: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    let mut o = SortOptions {
        key: a.key,
        key_type: match a.key_type {
            TypeArg::String => KeyType::String,
            TypeArg::Number => KeyType::Number,
            TypeArg::Bool => KeyType::Bool,
        },
        memory_limit: a.memory_bytes,
        max_record_bytes: a.max_record_bytes,
        temp_disk_limit: a.temp_disk_bytes,
        fan_in: a.fan_in,
        null_policy: match a.nulls {
            NullArg::First => NullPolicy::First,
            NullArg::Last => NullPolicy::Last,
        },
        malformed_policy: match a.malformed {
            MalformedArg::Error => MalformedPolicy::Error,
            MalformedArg::Skip => MalformedPolicy::Skip,
        },
        ..SortOptions::default()
    };
    if !a.temp_dir.as_os_str().is_empty() {
        o.temp_dir = a.temp_dir
    }
    let s = sort_jsonl(a.input, a.output, &o)?;
    println!("input_records={} output_records={} skipped_records={} runs_created={} merge_passes={} spill_bytes={} peak_buffered_bytes={} checksum={:016x}",s.input_records,s.output_records,s.skipped_records,s.runs_created,s.merge_passes,s.spill_bytes,s.peak_buffered_bytes,s.checksum);
    Ok(())
}
