use std::{env, fs, process};
use wasm_component_compat_linker::{link, parse};
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 2 {
        return Err("usage: wasm-component-compat-linker CONSUMER.json PROVIDER.json".into());
    }
    let c = parse(&fs::read(&args[0]).map_err(|e| format!("{}: {e}", args[0]))?)?;
    let p = parse(&fs::read(&args[1]).map_err(|e| format!("{}: {e}", args[1]))?)?;
    let r = link(&c, &p);
    println!(
        "{}",
        serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?
    );
    if !r.compatible {
        process::exit(1)
    }
    Ok(())
}
