use cpu_kernel_fusion_planner::{plan, Graph, Weights};
use std::{env, fs, process};
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 4 {
        eprintln!(
            "usage: cpu-kernel-fusion-planner GRAPH.json [--compute-weight N] [--memory-weight N]"
        );
        process::exit(2);
    }
    let mut weights = Weights::default();
    let mut index = 2;
    while index < args.len() {
        if index + 1 >= args.len() {
            eprintln!("missing value for {}", args[index]);
            process::exit(2);
        }
        let value = match args[index + 1].parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("invalid weight {}", args[index + 1]);
                process::exit(2);
            }
        };
        match args[index].as_str() {
            "--compute-weight" => weights.compute = value,
            "--memory-weight" => weights.intermediate_memory = value,
            _ => {
                eprintln!("unknown option {}", args[index]);
                process::exit(2);
            }
        }
        index += 2;
    }
    let text = fs::read_to_string(&args[1]).unwrap_or_else(|e| {
        eprintln!("cannot read graph: {e}");
        process::exit(1)
    });
    let graph = Graph::parse_json(&text).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1)
    });
    let result = plan(&graph, &weights).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1)
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&result).expect("plan serialization")
    );
}
