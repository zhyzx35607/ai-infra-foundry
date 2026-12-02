use std::{env, fs, process};
use wasm_fuel_budget_analyzer::{analyze, Policy};
fn main() {
    let a: Vec<String> = env::args().skip(1).collect();
    if a.len() != 2 {
        eprintln!("usage: wasm-fuel-budget-analyzer MODULE.wasm POLICY.json");
        process::exit(2)
    }
    let result = (|| {
        let module = fs::read(&a[0]).map_err(|e| e.to_string())?;
        let p: Policy = serde_json::from_slice(&fs::read(&a[1]).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        analyze(&module, &p)
    })();
    match result {
        Ok(d) => {
            println!("{}", serde_json::to_string(&d).unwrap());
            if !d.admitted {
                process::exit(1)
            }
        }
        Err(e) => {
            println!(
                "{{\"admitted\":false,\"error\":{}}}",
                serde_json::to_string(&e).unwrap()
            );
            process::exit(1)
        }
    }
}
