use std::{env, fs, process::ExitCode};
use wasm_fuel_profiler::{profile_bytes, CostTable, Limits};
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 {
        return Err("usage: wasm-fuel-profiler <module.wasm> [cost-table.json]".into());
    }
    let table = if let Some(path) = args.get(2) {
        serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
    } else {
        CostTable::default()
    };
    let bytes = fs::read(&args[1]).map_err(|e| e.to_string())?;
    let report = profile_bytes(&bytes, &table, &Limits::default()).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
