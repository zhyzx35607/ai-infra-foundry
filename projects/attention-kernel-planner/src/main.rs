use attention_kernel_planner::{enumerate, DType, Hardware, Workload};
use std::fs;

fn parse_dtype(value: &str) -> Result<DType, String> {
    match value.to_ascii_lowercase().as_str() {
        "f16" | "fp16" => Ok(DType::F16),
        "bf16" => Ok(DType::Bf16),
        "f32" | "fp32" => Ok(DType::F32),
        _ => Err(format!(
            "unsupported dtype {value:?}, use f16, bf16, or f32"
        )),
    }
}

fn usage() -> &'static str {
    "usage: attention-kernel-planner sweep --batch N --sequence N --heads N --head-dim N [--dtype f16|bf16|f32] [--causal] [--hardware FILE] [--json]"
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("sweep") {
        return Err(usage().into());
    }
    let mut batch = None;
    let mut sequence = None;
    let mut heads = None;
    let mut head_dim = None;
    let mut dtype = DType::F16;
    let mut causal = false;
    let mut hardware_file = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--batch" => {
                batch = Some(
                    args.next()
                        .ok_or("missing --batch value")?
                        .parse::<u32>()
                        .map_err(|_| "invalid --batch value")?,
                )
            }
            "--sequence" => {
                sequence = Some(
                    args.next()
                        .ok_or("missing --sequence value")?
                        .parse::<u32>()
                        .map_err(|_| "invalid --sequence value")?,
                )
            }
            "--heads" => {
                heads = Some(
                    args.next()
                        .ok_or("missing --heads value")?
                        .parse::<u32>()
                        .map_err(|_| "invalid --heads value")?,
                )
            }
            "--head-dim" => {
                head_dim = Some(
                    args.next()
                        .ok_or("missing --head-dim value")?
                        .parse::<u32>()
                        .map_err(|_| "invalid --head-dim value")?,
                )
            }
            "--dtype" => dtype = parse_dtype(&args.next().ok_or("missing --dtype value")?)?,
            "--causal" => causal = true,
            "--hardware" => hardware_file = Some(args.next().ok_or("missing --hardware path")?),
            "--json" => json = true,
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg:?}\n{}", usage())),
        }
    }
    let workload = Workload {
        batch: batch.ok_or("--batch is required")?,
        sequence: sequence.ok_or("--sequence is required")?,
        heads: heads.ok_or("--heads is required")?,
        head_dim: head_dim.ok_or("--head-dim is required")?,
        dtype,
        causal,
    };
    let hardware = if let Some(path) = hardware_file {
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        serde_json::from_slice::<Hardware>(&bytes).map_err(|error| error.to_string())?
    } else {
        Hardware::default()
    };
    let plan = enumerate(&workload, &hardware).map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?
        );
    } else {
        println!("query,key,warps,feasible,shared_bytes,register_proxy,resident_blocks,occupancy,padding_waste,estimated_bytes,grid_blocks,score,rejection");
        for candidate in &plan.candidates {
            println!(
                "{},{},{},{},{},{},{},{:.6},{:.6},{},{},{},\"{}\"",
                candidate.tile.query,
                candidate.tile.key,
                candidate.tile.warps,
                candidate.feasible,
                candidate.shared_memory_bytes,
                candidate.registers_per_thread,
                candidate.resident_blocks_per_sm,
                candidate.occupancy,
                candidate.padding_waste,
                candidate.estimated_bytes,
                candidate.grid_blocks,
                candidate
                    .score
                    .map_or_else(String::new, |score| format!("{score:.8}")),
                candidate.rejection.join("; ")
            );
        }
        eprintln!("selected={:?}", plan.selected);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
