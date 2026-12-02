use std::{env, fs, process};
use wasm_component_linker::{diagnostics_json, Interface};
fn main() {
    let args = env::args().skip(1);
    let paths: Vec<_> = args.collect();
    if paths.is_empty() {
        eprintln!("usage: wasm-component-linker <interface-file> [interface-file ...]");
        process::exit(2)
    }
    let mut interfaces = Vec::new();
    for path in paths {
        let input = fs::read_to_string(&path).unwrap_or_else(|e| {
            eprintln!("{{\"error\":{}}}", json_quote(&format!("{path}: {e}")));
            process::exit(2)
        });
        match Interface::parse(&input) {
            Ok(i) => interfaces.push(i),
            Err(e) => {
                println!("{{\"diagnostics\":[{{\"code\":\"parse_error\",\"component\":\"\",\"detail\":{},\"symbol\":\"\"}}]}}", json_quote(&format!("{path}: {e}")));
                process::exit(1)
            }
        }
    }
    match Interface::merge(interfaces) {
        Err(e) => {
            println!("{{\"diagnostics\":[{{\"code\":\"parse_error\",\"component\":\"\",\"detail\":{},\"symbol\":\"\"}}]}}", json_quote(&e));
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

fn json_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
