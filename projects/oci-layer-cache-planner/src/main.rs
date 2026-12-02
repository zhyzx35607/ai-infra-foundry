use oci_layer_cache_planner::{compare_policies, parse_scenario, replay, Limits};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

const MAX_SCENARIO_BYTES: u64 = 16 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("oci-layer-cache-planner: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut compare = false;
    let mut json = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--input requires a path".to_string())?;
                input = Some(PathBuf::from(value));
            }
            "--compare" => compare = true,
            "--json" => json = true,
            "--help" | "-h" => {
                println!("Usage: oci-layer-cache-planner --input PATH [--compare] [--json]\n\nReplays ordered image-layer builds against worker-local caches. --compare evaluates each configured eviction policy on identical worker capacities and build placement.");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other:?} (use --help)")),
        }
    }

    let input = input.ok_or_else(|| "--input is required (use --help)".to_string())?;
    let bytes = read_scenario(&input)?;
    let scenario = parse_scenario(&bytes, &Limits::default())?;
    if compare {
        let result = compare_policies(&scenario)?;
        print_result(
            if json {
                "policy_comparison"
            } else {
                "Policy comparison"
            },
            &result,
            json,
        )
    } else {
        let result = replay(&scenario)?;
        print_result(if json { "replay" } else { "Replay" }, &result, json)
    }
}

fn read_scenario(path: &PathBuf) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_SCENARIO_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_SCENARIO_BYTES {
        return Err(format!(
            "scenario exceeds the {}-byte input limit",
            MAX_SCENARIO_BYTES
        ));
    }
    Ok(bytes)
}

fn print_result<T: serde::Serialize>(label: &str, result: &T, json: bool) -> Result<(), String> {
    let value =
        serde_json::to_value(result).map_err(|error| format!("cannot encode result: {error}"))?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&value).map_err(|error| error.to_string())?
        );
        return Ok(());
    }

    println!("{label}");
    print_human_value(&value, 0);
    Ok(())
}

fn print_human_value(value: &serde_json::Value, depth: usize) {
    let indent = "  ".repeat(depth);
    match value {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                        println!("{indent}{key}:");
                        print_human_value(value, depth + 1);
                    }
                    _ => println!("{indent}{key}: {}", display_scalar(value)),
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                        println!("{indent}- [{index}]");
                        print_human_value(item, depth + 1);
                    }
                    _ => println!("{indent}- {}", display_scalar(item)),
                }
            }
        }
        _ => println!("{indent}{}", display_scalar(value)),
    }
}

fn display_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}
