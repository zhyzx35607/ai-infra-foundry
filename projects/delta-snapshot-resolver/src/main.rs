use delta_snapshot_resolver::resolve;
use std::{env, path::Path, process};

fn usage() -> ! {
    eprintln!("Usage: delta-snapshot-resolver <table-path> <version> [--manifest]");
    process::exit(2)
}
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 || args.len() > 4 {
        usage()
    }
    let version = match args[2].parse::<u64>() {
        Ok(v) => v,
        Err(_) => usage(),
    };
    let manifest = args.get(3).is_some_and(|v| v == "--manifest");
    if args.len() == 4 && !manifest {
        usage()
    }
    match resolve(
        Path::new(&args[1]),
        version,
        delta_snapshot_resolver::DEFAULT_MAX_LINE_BYTES,
    ) {
        Ok(s) => {
            if manifest {
                for f in s.files {
                    println!("{}", serde_json::to_string(&f).expect("file serialization"));
                }
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&s).expect("snapshot serialization")
                );
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(1)
        }
    }
}
