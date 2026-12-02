use rust_abi_auditor::{
    compare, comparison_json, inventory, inventory_json, Inventory, MAX_INPUT_BYTES,
};
use std::{env, fs, process};

fn usage() -> ! {
    eprintln!("usage: rust-abi-auditor capture <library-or-inventory.json> <baseline.json> | compare <baseline.json> <candidate-library-or-inventory.json>");
    process::exit(2);
}

fn read_bounded(path: &str) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("cannot stat {path}: {error}"))?;
    if metadata.len() > MAX_INPUT_BYTES as u64 {
        return Err(format!("{path} exceeds {MAX_INPUT_BYTES} byte input limit"));
    }
    let bytes = fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("{path} exceeds {MAX_INPUT_BYTES} byte input limit"));
    }
    Ok(bytes)
}

fn parse_inventory(path: &str) -> Result<Inventory, String> {
    let bytes = read_bounded(path)?;
    inventory(&bytes).map_err(|error| error.to_string())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [command, input, output] if command == "capture" => {
            let result = parse_inventory(input).and_then(|result| {
                fs::write(output, inventory_json(&result))
                    .map_err(|error| format!("cannot write {output}: {error}"))
            });
            if let Err(error) = result {
                eprintln!("{error}");
                process::exit(2);
            }
        }
        [command, baseline_path, candidate_path] if command == "compare" => {
            let result = parse_inventory(baseline_path).and_then(|baseline| {
                parse_inventory(candidate_path).map(|candidate| compare(&baseline, &candidate))
            });
            match result {
                Ok(report) => {
                    println!("{}", comparison_json(&report));
                    if !report.compatible {
                        process::exit(1);
                    }
                }
                Err(error) => {
                    eprintln!("{error}");
                    process::exit(2);
                }
            }
        }
        _ => usage(),
    }
}
