use parquet_pruning_planner::{plan_file, Predicate};
use std::{env, path::PathBuf, process};

fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().map(PathBuf::from);
    let (mut max_bytes, mut max_terms, mut pred) = (64 * 1024 * 1024u64, 64usize, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--predicate" => {
                pred = args
                    .next()
                    .and_then(|v| serde_json::from_str::<Predicate>(&v).ok())
            }
            "--max-metadata-bytes" => {
                max_bytes = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            "--max-predicate-terms" => {
                max_terms = args.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            _ => {
                eprintln!("unknown argument: {arg}");
                process::exit(2)
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: parquet-pruning-planner FILE --predicate JSON");
        process::exit(2)
    };
    let Some(predicate) = pred else {
        eprintln!("--predicate must contain valid predicate JSON");
        process::exit(2)
    };
    match plan_file(path, &predicate, max_bytes, max_terms) {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).unwrap()),
        Err(e) => {
            eprintln!("{e}");
            process::exit(1)
        }
    }
}
