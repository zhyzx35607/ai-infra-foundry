use oci_registry_auth_analyzer::analyze_flow;
use serde_json::{json, Value};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("oci-registry-auth-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("Usage: oci-registry-auth-analyzer [JSONL_FILE|-]");
        println!("Read JSONL records from a file or stdin and print JSONL reports.");
        return Ok(());
    }
    if args.len() > 1 {
        return Err("expected at most one JSONL input path".into());
    }

    match args.first() {
        Some(path) if path != "-" => {
            let file = File::open(PathBuf::from(path))?;
            process(BufReader::new(file))
        }
        _ => process(io::stdin().lock()),
    }
}

fn process<R: BufRead>(reader: R) -> Result<(), Box<dyn std::error::Error>> {
    for (line_index, line) in reader.lines().enumerate() {
        let line_number = line_index + 1;
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }

        let input: Value = serde_json::from_str(&line).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {line_number}: invalid JSON: {error}"),
            )
        })?;
        let headers = input
            .get("headers")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_record(line_number, "each record needs a headers array"))?;
        let headers: Vec<String> = headers
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid_record(line_number, "header entries must be strings"))
            })
            .collect::<Result<_, _>>()?;

        let report = analyze_flow(&headers);
        let steps: Vec<_> = report
            .steps
            .iter()
            .map(|step| {
                json!({
                    "step": step.step,
                    "scheme": step.scheme,
                    "service": step.service,
                    "scopes": step.scopes.iter().map(|scope| json!({
                        "repository": scope.repository,
                        "actions": scope.actions.iter().collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let findings: Vec<_> = report
            .findings
            .iter()
            .map(|finding| {
                json!({
                    "code": finding.code,
                    "step": finding.step,
                    "detail": finding.detail,
                })
            })
            .collect();
        let scope_differences: Vec<_> = report
            .scope_differences
            .iter()
            .map(|difference| {
                json!({
                    "step": difference.step,
                    "repository": difference.repository,
                    "previous_actions": difference.previous_actions.iter().collect::<Vec<_>>(),
                    "requested_actions": difference.requested_actions.iter().collect::<Vec<_>>(),
                    "added_actions": difference.added_actions.iter().collect::<Vec<_>>(),
                    "removed_actions": difference.removed_actions.iter().collect::<Vec<_>>(),
                })
            })
            .collect();
        println!(
            "{}",
            json!({
                "version": 1,
                "line": line_number,
                "steps": steps,
                "scope_differences": scope_differences,
                "findings": findings,
            })
        );
    }
    Ok(())
}

fn invalid_record(line_number: usize, message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("line {line_number}: {message}"),
    )
}
