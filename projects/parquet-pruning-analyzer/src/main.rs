use parquet_pruning_analyzer::{analyze, parse_snapshot, Predicate, MAX_INPUT_BYTES};
use std::{env, fs, process};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args[1] != "--metadata" {
        usage();
    }
    let Some(metadata_path) = args.get(2) else {
        usage();
    };
    let mut rest = args.iter().skip(3);
    let Some(flag) = rest.next() else {
        usage();
    };
    let Some(predicate_path) = rest.next() else {
        usage();
    };
    if flag != "--predicate" || rest.next().is_some() {
        usage();
    }
    let metadata = match fs::read(metadata_path) {
        Ok(bytes) => bytes,
        Err(e) => fail(&e.to_string()),
    };
    if metadata.len() > MAX_INPUT_BYTES {
        fail("input exceeds 4 MiB limit");
    }
    let snapshot = match parse_snapshot(&metadata) {
        Ok(value) => value,
        Err(e) => fail(&e),
    };
    let predicate_bytes = match fs::read(predicate_path) {
        Ok(bytes) => bytes,
        Err(e) => fail(&e.to_string()),
    };
    if predicate_bytes.len() > 16 * 1024 {
        fail("predicate exceeds 16 KiB limit");
    }
    let predicate: Predicate = match serde_json::from_slice(&predicate_bytes) {
        Ok(value) => value,
        Err(e) => fail(&format!("invalid predicate: {e}")),
    };
    match analyze(snapshot, &predicate) {
        Ok(report) => println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("report serialization")
        ),
        Err(e) => fail(&e),
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: parquet-pruning-analyzer --metadata SNAPSHOT.json --predicate PREDICATE.json"
    );
    process::exit(2)
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    process::exit(1)
}
