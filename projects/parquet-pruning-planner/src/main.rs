use parquet_pruning_planner::{plan_file, plan_metadata, Metadata, Predicate};
use std::{env, io::Read, path::PathBuf, process};

fn read_manifest(path: &str, max_bytes: u64) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err("metadata bound exceeded".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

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
        read_manifest(&path, max_bytes)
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
