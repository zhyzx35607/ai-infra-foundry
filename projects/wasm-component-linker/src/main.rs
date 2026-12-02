use std::{env, fs, process};
use wasm_component_linker::{diagnostics_json, Interface};
fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().unwrap_or_else(|| {
        eprintln!("usage: wasm-component-linker <interface-file>");
        process::exit(2)
    });
    if args.next().is_some() {
        eprintln!("usage: wasm-component-linker <interface-file>");
        process::exit(2)
    }
    let input = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{{\"error\":\"{e}\"}}");
        process::exit(2)
    });
    match Interface::parse(&input) {
        Err(e) => {
            println!(
                "{{\"diagnostics\":[{{\"code\":\"parse_error\",\"detail\":\"{}\"}}]}}",
                e.replace('"', "\\\"")
            );
            process::exit(1)
        }
        Ok(i) => match i.resolve() {
            Ok(p) => println!("{}", p.canonical_json()),
            Err(d) => {
                println!("{}", diagnostics_json(&d));
                process::exit(1)
            }
        },
    }
}
