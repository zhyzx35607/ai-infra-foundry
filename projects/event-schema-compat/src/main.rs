use event_schema_compat::{compare, parse_schema};
use serde_json::{json, Value};
use std::io::{self, BufRead};

fn fail(message: impl std::fmt::Display) -> Value {
    json!({"error": message.to_string()})
}

fn process(line: &str) -> (Value, bool) {
    let input: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return (fail(e), true),
    };
    let operation = input.get("op").and_then(Value::as_str).unwrap_or("compare");
    let result = match operation {
        "compare" => {
            let writer = input.get("writer").and_then(Value::as_str);
            let reader = input.get("reader").and_then(Value::as_str);
            match (writer, reader) {
                (Some(w), Some(r)) => match (parse_schema(w), parse_schema(r)) {
                    (Ok(w), Ok(r)) => {
                        let report = compare(&w, &r);
                        let breaking = !report.compatible;
                        (serde_json::to_value(report).unwrap_or_else(fail), breaking)
                    }
                    (Err(e), _) | (_, Err(e)) => (fail(e), true),
                },
                _ => (
                    fail("compare requires string writer and reader schema JSON"),
                    true,
                ),
            }
        }
        "matrix" => {
            let schemas = input.get("schemas").and_then(Value::as_array);
            match schemas {
                Some(items) => {
                    let parsed: Result<Vec<_>, _> = items
                        .iter()
                        .map(|item| {
                            let name = item.get("name").and_then(Value::as_str).unwrap_or("schema");
                            let source = item
                                .get("schema")
                                .and_then(Value::as_str)
                                .ok_or_else(|| format!("{name}: schema must be a JSON string"))?;
                            parse_schema(source)
                                .map(|schema| (name.to_owned(), schema))
                                .map_err(|e| format!("{name}: {e}"))
                        })
                        .collect();
                    match parsed {
                        Ok(schemas) => {
                            let mut entries = Vec::new();
                            let mut breaking = false;
                            for (writer_name, writer) in &schemas {
                                for (reader_name, reader) in &schemas {
                                    let report = compare(writer, reader);
                                    breaking |= !report.compatible;
                                    entries.push(json!({"writer": writer_name, "reader": reader_name, "report": report}));
                                }
                            }
                            (json!({"results": entries}), breaking)
                        }
                        Err(e) => (fail(e), true),
                    }
                }
                None => (fail("matrix requires schemas array"), true),
            }
        }
        _ => (fail(format!("unknown op: {operation}")), true),
    };
    result
}

fn main() {
    let stdin = io::stdin();
    let mut failed = false;
    for line in stdin.lock().lines() {
        match line {
            Ok(line) if line.trim().is_empty() => {}
            Ok(line) => {
                let (value, breaking) = process(&line);
                failed |= breaking;
                println!("{}", value);
            }
            Err(error) => {
                println!("{}", fail(error));
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
