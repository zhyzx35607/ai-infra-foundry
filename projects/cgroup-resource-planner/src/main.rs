use cgroup_resource_planner::{plan, synthetic_sweep, Policy};
use std::io::{self, Read};

fn main() {
    let mut args = std::env::args().skip(1);
    let sweep = match args.next().as_deref() {
        None => false,
        Some("--sweep") => true,
        Some(arg) => { eprintln!("unknown argument: {arg}"); std::process::exit(2); }
    };
    if args.next().is_some() { eprintln!("unexpected extra argument"); std::process::exit(2); }
    if sweep {
        println!("{}", serde_json::to_string(&synthetic_sweep()).expect("serialize sweep"));
        return;
    }
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) { eprintln!("{error}"); std::process::exit(2); }
    let policy: Policy = match serde_json::from_str(&input) {
        Ok(policy) => policy,
        Err(error) => { println!("{}", serde_json::json!({"error": error.to_string()})); std::process::exit(2); }
    };
    let result = plan(&policy);
    println!("{}", serde_json::to_string(&result).expect("serialize plan"));
    if !result.feasible { std::process::exit(1); }
}
