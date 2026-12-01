use gpu_memory_planner::{output_sweep, parse_sweep_values, Scenario};
use std::{env, fs, io::{self, Read}};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = None;
    let mut sweep: Option<(String, String)> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input requires a path")?),
            "--sweep" => { let field = args.next().ok_or("--sweep requires a field")?; let values = args.next().ok_or("--sweep requires values")?; sweep = Some((field, values)); },
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let source = if let Some(path) = input { fs::read_to_string(path).map_err(|e| e.to_string())? } else { let mut text = String::new(); io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?; text };
    let scenario: Scenario = serde_json::from_str(&source).map_err(|e| e.to_string())?;
    let result = if let Some((field, values)) = sweep { let values = parse_sweep_values(&values)?; output_sweep(&field, &scenario.sweep(&field, &values)?)? } else { serde_json::to_value(scenario.plan()?).map_err(|e| e.to_string())? };
    println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
