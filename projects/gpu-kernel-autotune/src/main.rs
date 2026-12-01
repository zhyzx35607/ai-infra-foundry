use gpu_kernel_autotune::{search, PlanInput};
use std::{env, fs, process};

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: gpu-kernel-autotune <plan.json>");
        process::exit(2);
    };
    if args.next().is_some() {
        eprintln!("usage: gpu-kernel-autotune <plan.json>");
        process::exit(2);
    }
    let raw = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("cannot read input: {e}");
        process::exit(2)
    });
    let input: PlanInput = serde_json::from_str(&raw).unwrap_or_else(|e| {
        eprintln!("invalid input JSON: {e}");
        process::exit(2)
    });
    let plan = search(&input).unwrap_or_else(|e| {
        eprintln!("invalid plan: {e}");
        process::exit(2)
    });
    println!("GPU kernel launch plan (schema v{})", plan.schema_version);
    println!(
        "examined={} feasible={} rejected={}",
        plan.examined,
        plan.candidates.len(),
        plan.rejected.len()
    );
    println!("rank  pareto  block  dynamic_smem  resident/SM  occupancy  latency_ms  evidence");
    for (n, c) in plan.candidates.iter().enumerate() {
        println!(
            "{:>4}  {:>6}  {:>5}  {:>12}  {:>11}  {:>9.3}  {:>10.6}  {}",
            n + 1,
            if c.pareto_optimal { "yes" } else { "no" },
            c.block[0],
            c.shared_memory,
            c.resident_blocks_per_sm,
            c.occupancy,
            c.latency_ms,
            c.timing_source
        );
    }
    if !plan.rejected.is_empty() {
        println!("rejected candidates:");
        for r in plan.rejected {
            println!(
                "  block={} dynamic_smem={} reason={}",
                r.block[0], r.shared_memory, r.reason
            );
        }
    }
    println!("Estimate timings are synthetic planning values, never device measurements.");
}
