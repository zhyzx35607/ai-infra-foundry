use json_schema_compat_analyzer::{compare, Direction, Schema};
use serde_json::json;
use std::{
    env, fs,
    io::{self, Read},
    process,
};

const MAX_INPUT_BYTES: usize = 1_048_576;

fn read_input(path: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    if path == "-" {
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("stdin: {error}"))?;
    } else {
        let file = fs::File::open(path).map_err(|error| format!("{path}: {error}"))?;
        file.take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{path}: {error}"))?;
    }
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("{path}: input exceeds 1 MiB limit"));
    }
    String::from_utf8(bytes).map_err(|error| format!("{path}: input is not UTF-8: {error}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        return Err(format!(
            "usage: {} OLD_SCHEMA.json NEW_SCHEMA.json (use - for stdin)",
            args.first()
                .map(String::as_str)
                .unwrap_or("json-schema-compat-analyzer")
        ));
    }
    let old_text = read_input(&args[1])?;
    let new_text = read_input(&args[2])?;
    let old_value: serde_json::Value = serde_json::from_str(&old_text)
        .map_err(|error| format!("old schema: invalid JSON: {error}"))?;
    let new_value: serde_json::Value = serde_json::from_str(&new_text)
        .map_err(|error| format!("new schema: invalid JSON: {error}"))?;
    let old = Schema::parse(&old_value).map_err(|error| format!("old schema: {error}"))?;
    let new = Schema::parse(&new_value).map_err(|error| format!("new schema: {error}"))?;
    let report = json!({
        "request": compare(&old, &new, Direction::Request),
        "response": compare(&old, &new, Direction::Response),
        "diagnostics": {"old": old.diagnostics, "new": new.diagnostics}
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{}", json!({"error": error}));
        process::exit(2);
    }
}
