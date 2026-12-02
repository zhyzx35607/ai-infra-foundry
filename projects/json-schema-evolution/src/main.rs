use json_schema_evolution::{compare, parse_schema};
use serde_json::json;
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--fixtures") {
        if args.len() != 3 {
            return Err(format!(
                "usage: {} --fixtures CLASSIFICATIONS.json",
                args[0]
            ));
        }
        let text = fs::read_to_string(&args[2]).map_err(|e| format!("{}: {e}", args[2]))?;
        let cases: Vec<FixtureCase> =
            serde_json::from_str(&text).map_err(|e| format!("fixture file: {e}"))?;
        let mut passed = true;
        let mut results = Vec::new();
        for case in cases {
            let old =
                parse_schema(&case.old).map_err(|e| format!("{} old schema: {e}", case.name))?;
            let new =
                parse_schema(&case.new).map_err(|e| format!("{} new schema: {e}", case.name))?;
            let report = compare(&old, &new);
            let matches = report.backward_compatible == case.backward_compatible
                && report.forward_compatible == case.forward_compatible;
            passed &= matches;
            results.push(json!({"name":case.name,"matches_expected":matches,"report":report}));
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"passed":passed,"results":results}))
                .map_err(|e| e.to_string())?
        );
        if !passed {
            process::exit(1);
        }
        return Ok(());
    }
    if args.len() != 3 {
        return Err(format!(
            "usage: {} OLD_SCHEMA.json NEW_SCHEMA.json",
            args.first()
                .map(String::as_str)
                .unwrap_or("json-schema-evolution")
        ));
    }
    let old_text = fs::read_to_string(&args[1]).map_err(|e| format!("{}: {e}", args[1]))?;
    let new_text = fs::read_to_string(&args[2]).map_err(|e| format!("{}: {e}", args[2]))?;
    let old = parse_schema(&old_text).map_err(|e| format!("old schema: {e}"))?;
    let new = parse_schema(&new_text).map_err(|e| format!("new schema: {e}"))?;
    let report = compare(&old, &new);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    if !report.backward_compatible || !report.forward_compatible {
        process::exit(1);
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct FixtureCase {
    name: String,
    old: String,
    new: String,
    backward_compatible: bool,
    forward_compatible: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{}", json!({"error":error}));
        process::exit(2);
    }
}
