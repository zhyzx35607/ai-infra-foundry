use std::{env, fs, process};
use wasm_fuel_cost_planner::{estimate, Profile};
fn main() {
    let a: Vec<_> = env::args().skip(1).collect();
    if a.len() != 2 {
        eprintln!("usage: wasm-fuel-cost-planner <module.wasm> <profile.json>");
        process::exit(2)
    }
    let bytes = fs::read(&a[0]).unwrap_or_else(|e| {
        eprintln!("read error: {e}");
        process::exit(2)
    });
    let raw = fs::read_to_string(&a[1]).unwrap_or_else(|e| {
        eprintln!("profile read error: {e}");
        process::exit(2)
    });
    let p = Profile::parse(&raw).unwrap_or_else(|e| {
        eprintln!("invalid profile: {e}");
        process::exit(2)
    });
    match estimate(&bytes, &p) {
        Ok(r) => println!("{}", r.json()),
        Err(e) => {
            eprintln!("analysis error: {e}");
            process::exit(1)
        }
    }
}
