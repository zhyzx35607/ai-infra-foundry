use python_dependency_resolver::{resolve, Snapshot};
use std::{env, fs, process};
fn main() {
    let args: Vec<_> = env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: python-dependency-resolver INPUT.json");
        process::exit(2)
    }
    let result = fs::read_to_string(&args[1])
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str::<Snapshot>(&s).map_err(|e| e.to_string()))
        .and_then(|s| resolve(&s))
        .and_then(|p| serde_json::to_string_pretty(&p).map_err(|e| e.to_string()));
    match result {
        Ok(s) => println!("{s}"),
        Err(e) => {
            eprintln!("resolution failed: {e}");
            process::exit(1)
        }
    }
}
