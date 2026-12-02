use std::{env, fs, process};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: transformer-op-fusion-planner <dag.json>");
        process::exit(2);
    }
    let result = fs::read_to_string(&args[1])
        .map_err(|e| e.to_string())
        .and_then(|s| transformer_op_fusion_planner::plan_json(&s));
    match result {
        Ok(output) => println!("{output}"),
        Err(e) => { eprintln!("{e}"); process::exit(1); }
    }
}
