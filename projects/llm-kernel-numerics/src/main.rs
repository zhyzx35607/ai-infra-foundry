use llm_kernel_numerics::{analyze, Plan};
use std::{env, fs, process};
fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().unwrap_or_else(|| {
        eprintln!("usage: llm-kernel-numerics <manifest.json>");
        process::exit(2)
    });
    if args.next().is_some() {
        eprintln!("usage: llm-kernel-numerics <manifest.json>");
        process::exit(2);
    }
    let source = fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        process::exit(2)
    });
    let plan: Plan = serde_json::from_str(&source).unwrap_or_else(|e| {
        eprintln!("invalid manifest: {e}");
        process::exit(2)
    });
    let report = analyze(&plan);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serialization is infallible")
    );
}
