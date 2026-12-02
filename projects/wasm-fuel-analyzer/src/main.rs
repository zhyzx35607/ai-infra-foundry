use std::{env, fs};
fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: wasm-fuel-analyzer MODULE.wasm");
        std::process::exit(2)
    };
    let data = fs::read(path).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    match wasm_fuel_analyzer::analyze(&data, &Default::default()) {
        Ok(r) => println!("{}", wasm_fuel_analyzer::to_json(&r)),
        Err(e) => {
            eprintln!("analysis error: {e}");
            std::process::exit(1)
        }
    }
}
