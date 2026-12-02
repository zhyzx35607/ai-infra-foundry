use std::env;
use std::process::ExitCode;
use tensor_weight_delta_inspector::{compare, read_inventory, CompareOptions};

fn usage() -> &'static str {
    "Usage:\n  tensor-weight-delta-inspector inventory <checkpoint.safetensors|directory>\n  tensor-weight-delta-inspector compare <reference> <candidate> [--sample N] [--sample-budget BYTES] [--atol VALUE] [--rtol VALUE]"
}
fn value<T: std::str::FromStr>(args: &[String], i: &mut usize, flag: &str) -> Result<T, String> {
    *i += 1;
    args.get(*i).ok_or_else(|| format!("missing value for {flag}"))?.parse().map_err(|_| format!("invalid value for {flag}"))
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("inventory") => {
            let path = args.get(2).ok_or_else(|| usage().to_owned())?;
            let result = read_inventory(path).map_err(|e| e.to_string())?;
            println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
        }
        Some("compare") => {
            let reference = args.get(2).ok_or_else(|| usage().to_owned())?;
            let candidate = args.get(3).ok_or_else(|| usage().to_owned())?;
            let mut options = CompareOptions::default(); let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--sample" => { options.sample_values = true; options.sample_count = value(&args, &mut i, "--sample")?; }
                    "--sample-budget" => options.sample_budget_bytes = value(&args, &mut i, "--sample-budget")?,
                    "--atol" => options.absolute_tolerance = value(&args, &mut i, "--atol")?,
                    "--rtol" => options.relative_tolerance = value(&args, &mut i, "--rtol")?,
                    flag => return Err(format!("unknown option {flag}\n{}", usage())),
                }
                i += 1;
            }
            let result = compare(reference, candidate, &options).map_err(|e| e.to_string())?;
            println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
        }
        _ => return Err(usage().to_owned()),
    }
    Ok(())
}
fn main() -> ExitCode { match run() { Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE } } }
