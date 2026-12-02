use cuda_graph_break_even_planner::Workload;
use std::{
    env, fs,
    io::{self, Read},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (input, table) = match args.as_slice() {
        [flag, path] if flag == "--table" => {
            (fs::read_to_string(path).map_err(|e| e.to_string())?, true)
        }
        [path] => (fs::read_to_string(path).map_err(|e| e.to_string())?, false),
        [] => {
            let mut s = String::new();
            io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            (s, false)
        }
        _ => return Err("usage: cuda-graph-break-even-planner [--table] [WORKLOAD.json]".into()),
    };
    let workloads: Vec<Workload> = if input.trim_start().starts_with('[') {
        serde_json::from_str(&input).map_err(|e| e.to_string())?
    } else {
        vec![serde_json::from_str(&input).map_err(|e| e.to_string())?]
    };
    let mut outputs = Vec::new();
    for w in workloads {
        outputs.push(w.plan()?);
    }
    if table {
        println!("SCENARIO             STRATEGY      FEASIBLE  TOTAL_US  AMORTIZED_US  BREAK_EVEN");
        for p in &outputs {
            for c in &p.candidates {
                println!(
                    "{:<20} {:<13} {:<8} {:>8.2}  {:>12.2}  {}",
                    p.name,
                    c.strategy,
                    c.feasible,
                    c.total_cost_us,
                    c.amortized_cost_us,
                    c.break_even_replays
                        .map(|x| x.to_string())
                        .unwrap_or_else(|| "never".into())
                );
            }
        }
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&outputs).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}
