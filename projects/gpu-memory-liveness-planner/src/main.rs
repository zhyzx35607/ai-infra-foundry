use clap::Parser;
use gpu_memory_liveness_planner::Workload;
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(about = "Estimate GPU tensor peak memory from operation dependencies and lifetimes")]
struct Args { workload: PathBuf, #[arg(short, long)] output: Option<PathBuf> }
fn run() -> Result<(), String> {
    let args=Args::parse(); let metadata=fs::metadata(&args.workload).map_err(|e|e.to_string())?;
    if metadata.len()>64*1024*1024 { return Err("workload exceeds 64 MiB limit".into()); }
    let data=fs::read(&args.workload).map_err(|e|e.to_string())?;
    let workload:Workload=serde_json::from_slice(&data).map_err(|e|e.to_string())?;
    let report=workload.report()?; let json=serde_json::to_string_pretty(&report).map_err(|e|e.to_string())?;
    if let Some(path)=args.output { fs::write(path,json).map_err(|e|e.to_string())?; } else { println!("{json}"); }
    Ok(())
}
fn main()->ExitCode { match run() { Ok(())=>ExitCode::SUCCESS, Err(e)=>{ eprintln!("error: {e}"); ExitCode::FAILURE } } }
