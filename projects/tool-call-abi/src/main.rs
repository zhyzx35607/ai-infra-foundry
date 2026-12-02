use serde_json::Value;
use std::{env, fs, process};
use tool_call_abi::{compile, Compilation, Diagnostic};

fn usage() -> ! {
    eprintln!("usage: tool-call-abi compile <contract.json> | inspect <contract.json> | fingerprint <contract.json>");
    process::exit(2)
}
fn read(path: &str) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        process::exit(2)
    });
    serde_json::from_str(&text).unwrap_or_else(|e| {
        eprintln!("{path}: invalid JSON: {e}");
        process::exit(2)
    })
}
fn fail(errors: &[Diagnostic]) -> ! {
    println!(
        "{}",
        serde_json::to_string(errors).unwrap_or_else(|_| "[]".into())
    );
    process::exit(2)
}
fn main() {
    let mut args = env::args().skip(1);
    let (command, path) = match (args.next(), args.next(), args.next()) {
        (Some(c), Some(p), None) if ["compile", "inspect", "fingerprint"].contains(&c.as_str()) => {
            (c, p)
        }
        _ => usage(),
    };
    let result = match compile(&read(&path)) {
        Ok(v) => v,
        Err(e) => fail(&e),
    };
    match command.as_str() {
        "compile" => print_compile(&result),
        "inspect" => println!(
            "{}",
            serde_json::to_string_pretty(&result.canonical_contract).unwrap()
        ),
        "fingerprint" => println!("{}", result.fingerprint),
        _ => unreachable!(),
    }
}
fn print_compile(result: &Compilation) {
    println!("{}", serde_json::to_string_pretty(result).unwrap());
}
