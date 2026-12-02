use clap::Parser;
use gpu_kv_block_allocator::{simulate, AdmissionMode, Policy, Workload};
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(about = "Simulate fixed-size GPU KV-cache block allocation")]
struct Args {
    #[arg(long)]
    workload: PathBuf,
    #[arg(long, value_enum)]
    policy: Option<PolicyArg>,
    #[arg(long, value_enum, default_value = "reject")]
    admission: AdmissionArg,
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum PolicyArg {
    FirstFit,
    BestFit,
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum AdmissionArg {
    Reject,
    Preempt,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let workload: Workload = serde_json::from_slice(&fs::read(args.workload)?)?;
    let admission = match args.admission {
        AdmissionArg::Reject => AdmissionMode::Reject,
        AdmissionArg::Preempt => AdmissionMode::Preempt,
    };
    let policies: Vec<Policy> = match args.policy {
        Some(PolicyArg::FirstFit) => vec![Policy::FirstFit],
        Some(PolicyArg::BestFit) => vec![Policy::BestFit],
        None => vec![Policy::FirstFit, Policy::BestFit],
    };
    let reports: Vec<_> = policies
        .into_iter()
        .map(|p| simulate(&workload, p, admission))
        .collect::<Result<_, _>>()?;
    println!("{}", serde_json::to_string_pretty(&reports)?);
    Ok(())
}
