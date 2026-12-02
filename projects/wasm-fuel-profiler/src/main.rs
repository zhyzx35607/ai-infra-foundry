use std::{env, fs::File, io::BufReader, process::ExitCode};
use wasm_fuel_profiler::{profile, CostTable, Limits};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 { return Err("usage: wasm-fuel-profiler <trace.jsonl> [cost-table.json]".into()); }
    let table = if args.len() == 3 {
        let file=File::open(&args[2]).map_err(|e|e.to_string())?;
        serde_json::from_reader(file).map_err(|e|e.to_string())?
    } else { CostTable::default() };
    let trace=BufReader::new(File::open(&args[1]).map_err(|e|e.to_string())?);
    let result=profile(trace,&table,&Limits::default()).map_err(|e|e.to_string())?;
    println!("{}",serde_json::to_string_pretty(&result).map_err(|e|e.to_string())?);
    Ok(())
}
fn main() -> ExitCode { match run() { Ok(())=>ExitCode::SUCCESS, Err(error)=>{ eprintln!("{error}"); ExitCode::FAILURE } } }
