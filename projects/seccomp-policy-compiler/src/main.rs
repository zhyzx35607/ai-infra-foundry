use seccomp_policy_compiler::compile_json;
use std::{env, fs, process};

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: seccomp-policy-compiler POLICY.json");
        process::exit(2);
    };
    if args.next().is_some() {
        eprintln!("usage: seccomp-policy-compiler POLICY.json");
        process::exit(2);
    }
    let input = fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        process::exit(2);
    });
    match compile_json(&input) {
        Ok(output) => println!("{output}"),
        Err(e) => {
            eprintln!("policy error: {e}");
            process::exit(1);
        }
    }
}
