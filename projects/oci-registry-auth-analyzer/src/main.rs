use oci_registry_auth_analyzer::analyze_flow;
use serde_json::{json, Value};
use std::io::{self, BufRead};

fn main() {
    if let Err(error) = run() {
        eprintln!("oci-registry-auth-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    for (line_number, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: Value = serde_json::from_str(&line)?;
        let headers = input
            .get("headers")
            .and_then(Value::as_array)
            .ok_or("each JSONL record needs a headers array")?;
        let headers: Vec<String> = headers
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or("header entries must be strings")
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
            .map(|f| json!({"code":f.code,"step":f.step,"detail":f.detail}))
            .collect();
        println!(
            "{}",
            json!({"version":1,"line":line_number+1,"steps":steps,"findings":findings})
        );
    }
    Ok(())
}
