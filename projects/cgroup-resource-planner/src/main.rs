use cgroup_resource_planner::{plan, synthetic_sweep, Policy};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.as_slice() == ["sweep"] || args.as_slice() == ["--sweep"] {
        println!("{}", serde_json::to_string_pretty(&synthetic_sweep())?);
        return Ok(());
    }
    if !args.is_empty() { return Err("usage: cgroup-resource-planner [--sweep] (reads one JSON input from stdin)".into()); }
    let mut source = String::new();
    io::stdin().read_to_string(&mut source)?;
    let input: Policy = serde_json::from_str(&source)?;
    println!("{}", serde_json::to_string_pretty(&plan(&input))?);
    Ok(())
}
