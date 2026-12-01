use gpu_memory_admission_planner::{capacity_sweep, Operation, Request};
use std::io::{self, Read};

fn run() -> Result<(), String> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).map_err(|e| e.to_string())?;
    let request: Request = serde_json::from_str(&input).map_err(|e| format!("invalid request JSON: {e}"))?;
    let output = match request.operation {
        Operation::Plan => serde_json::to_value(request.plan()?).map_err(|e| e.to_string())?,
        Operation::CapacitySweep => {
            let sweep = capacity_sweep(&request)?;
            serde_json::json!({"schema_version":1,"operation":"capacity_sweep","scenarios":sweep.into_iter().map(|(capacity_bytes, plan)| serde_json::json!({"capacity_bytes":capacity_bytes,"plan":plan})).collect::<Vec<_>>()})
        }
    };
    println!("{}", serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?);
    Ok(())
}
fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
