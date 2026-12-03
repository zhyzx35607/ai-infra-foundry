use mvcc_lsm_kernel::{verify, Mutation, Store};
use std::error::Error;
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("verify") => {
            let mut seed = 45_u64;
            let mut crash_cases = 64_usize;
            while let Some(flag) = args.next() {
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                match flag.as_str() {
                    "--seed" => seed = value.parse()?,
                    "--crash-cases" => crash_cases = value.parse()?,
                    _ => return Err(format!("unknown verify option: {flag}").into()),
                }
            }
            verify::run(seed, crash_cases)?;
        }
        Some("demo") => {
            let path = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("mvcc-lsm-demo"));
            let mut store = Store::open(&path)?;
            store.write_batch(vec![
                Mutation::Put {
                    key: b"amber".to_vec(),
                    value: b"1".to_vec(),
                },
                Mutation::Put {
                    key: b"birch".to_vec(),
                    value: b"2".to_vec(),
                },
            ])?;
            let snapshot = store.snapshot();
            store.write_batch(vec![Mutation::Delete {
                key: b"amber".to_vec(),
            }])?;
            store.flush_with_crash(None)?;
            let rows = store.scan(&snapshot, None, None)?;
            println!("snapshot rows: {}", rows.len());
            println!("stats: {:?}", store.stats());
        }
        _ => {
            eprintln!("usage: mvcc-lsm-kernel verify [--seed N] [--crash-cases N]");
            eprintln!("       mvcc-lsm-kernel demo [directory]");
            return Err("missing or unknown command".into());
        }
    }
    Ok(())
}
