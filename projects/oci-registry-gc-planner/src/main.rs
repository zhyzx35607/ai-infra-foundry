use oci_registry_gc_planner::analyze_file;
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut max_nodes = 1_000_000usize;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = args.next().map(PathBuf::from),
            "--max-nodes" => max_nodes = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| { eprintln!("invalid --max-nodes"); std::process::exit(2) }),
            "--help" | "-h" => { println!("Usage: oci-registry-gc-planner --input INVENTORY.json [--max-nodes N]"); return; }
            _ => { eprintln!("unknown argument {arg}"); std::process::exit(2); }
        }
    }
    let Some(input) = input else { eprintln!("--input is required"); std::process::exit(2); };
    match analyze_file(&input, max_nodes) {
        Ok(plan) => println!("{}", serde_json::to_string(&plan).expect("plan serializes")),
        Err(error) => { eprintln!("oci-registry-gc-planner: {error}"); std::process::exit(1); }
    }
}
