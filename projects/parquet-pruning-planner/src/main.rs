use parquet_pruning_planner::{plan_file, plan_metadata, Metadata, Predicate};
use std::{env, path::PathBuf, process};

fn main() {
    let mut args = env::args().skip(1);
    let path = args.next();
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
        eprintln!("usage: parquet-pruning-planner FILE.json --predicate JSON");
        process::exit(2)
    };
    let Some(predicate) = pred else {
        eprintln!("--predicate must contain valid predicate JSON");
        process::exit(2)
    };
    let result = if path.ends_with(".json") {
        std::fs::metadata(&path)
            .and_then(|m| {
                if m.len() <= max_bytes {
                    Ok(())
                } else {
                    Err(std::io::Error::other("metadata bound exceeded"))
                }
            })
            .map_err(|e| e.to_string())
            .and_then(|_| std::fs::read_to_string(&path).map_err(|e| e.to_string()))
            .and_then(|data| serde_json::from_str::<Metadata>(&data).map_err(|e| e.to_string()))
            .and_then(|metadata| plan_metadata(&metadata, &predicate, max_terms))
    } else {
        plan_file(PathBuf::from(path), &predicate, max_bytes, max_terms)
    };
    match result {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).unwrap()),
        Err(e) => {
            eprintln!("{e}");
            process::exit(1)
        }
    }
}
