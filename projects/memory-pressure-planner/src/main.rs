use memory_pressure_planner::{policy_sweep, simulate, synthetic_workload, Scenario};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--synthetic"] {
        println!(
            "{}",
            serde_json::to_string_pretty(&simulate(&synthetic_workload()))?
        );
        return Ok(());
    }
    if args.as_slice() == ["--sweep"] {
        let s = synthetic_workload();
        let limits = [800, 1000, 1200, 1400, 1600];
        println!(
            "{}",
            serde_json::to_string_pretty(&policy_sweep(&s, &limits))?
        );
        return Ok(());
    }
    if !args.is_empty() {
        return Err("usage: memory-pressure-planner [--synthetic|--sweep] (otherwise reads Scenario JSON from stdin)".into());
    }
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let s: Scenario = serde_json::from_str(&input)?;
    println!("{}", serde_json::to_string_pretty(&simulate(&s))?);
    Ok(())
}
