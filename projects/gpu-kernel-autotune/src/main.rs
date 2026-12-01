use gpu_kernel_autotune::{search, PlanInput, SyntheticCost};
use std::{env, fs, process};
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: gpu-kernel-autotune <plan.json>");
        process::exit(2)
    }
    let raw = fs::read_to_string(&args[1]).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(2)
    });
    let input: PlanInput = serde_json::from_str(&raw).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(2)
    });
    let plan = search(&input, &SyntheticCost);
    println!("{}", serde_json::to_string_pretty(&plan).unwrap());
}
