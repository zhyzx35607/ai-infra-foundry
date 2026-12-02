use std::{env, fs, process};
use wasm_fuel_budget_estimator::analyze;

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: wasm-fuel-budget-estimator <module.wasm>");
        process::exit(2);
    };
    if args.next().is_some() {
        eprintln!("usage: wasm-fuel-budget-estimator <module.wasm>");
        process::exit(2);
    }
    let data = fs::read(&path).unwrap_or_else(|error| {
        eprintln!("read error: {error}");
        process::exit(2);
    });
    match analyze(&data) {
        Ok(report) => println!("{}", report.to_json()),
        Err(error) => {
            eprintln!("invalid or unsupported module: {error}");
            process::exit(1);
        }
    }
}
