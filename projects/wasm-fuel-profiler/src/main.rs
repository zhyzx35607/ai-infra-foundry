use std::{env, path::Path, process::ExitCode};
use wasm_fuel_profiler::{profile, Limits};
fn run() -> Result<(), String> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 3 {
        return Err("usage: wasm-fuel-profiler run <module.wasm> [--export name] [--fuel n] [--host-calls n] [--max-input n] [--compare other.wasm]".into());
    }
    if a[1] != "run" {
        return Err("expected run subcommand".into());
    }
    let mut lim = Limits::default();
    let mut export = "run".to_string();
    let mut compare = None;
    let mut i = 3;
    while i < a.len() {
        let key = &a[i];
        let value = a
            .get(i + 1)
            .ok_or_else(|| format!("missing value for {key}"))?;
        match key.as_str() {
            "--export" => export = value.clone(),
            "--fuel" => lim.fuel = value.parse().map_err(|_| "invalid fuel".to_string())?,
            "--host-calls" => {
                lim.host_calls = value
                    .parse()
                    .map_err(|_| "invalid host calls".to_string())?
            }
            "--max-input" => {
                lim.input_bytes = value
                    .parse()
                    .map_err(|_| "invalid input size".to_string())?
            }
            "--compare" => compare = Some(value.clone()),
            _ => return Err(format!("unknown option {key}")),
        }
        i += 2
    }
    let first = profile(Path::new(&a[2]), &export, &lim).map_err(|e| e.to_string())?;
    let out = if let Some(path) = compare {
        let second = profile(Path::new(&path), &export, &lim).map_err(|e| e.to_string())?;
        serde_json::json!({"baseline":first,"comparison":second})
    } else {
        serde_json::to_value(first).map_err(|e| e.to_string())?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
