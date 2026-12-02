use openapi_auth_coverage_auditor::{audit, compare};
use serde_json::json;
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [input] => {
            let source = fs::read_to_string(input).map_err(|e| format!("{input}: {e}"))?;
            let result = audit(&source)?;
            println!("{}", serde_json::to_string_pretty(&json!({"operations":result.operations.iter().map(|o| json!({"path":o.path,"method":o.method,"effective_policy":o.policy,"location":{"line":o.location.line,"column":o.location.column}})).collect::<Vec<_>>(),"findings":result.findings.iter().map(finding_json).collect::<Vec<_>>()})).unwrap());
        }
        [flag, before, after] if flag == "--compare" => {
            let old = audit(&fs::read_to_string(before).map_err(|e| format!("{before}: {e}"))?)?;
            let new = audit(&fs::read_to_string(after).map_err(|e| format!("{after}: {e}"))?)?;
            let findings = compare(&old, &new);
            println!("{}", serde_json::to_string_pretty(&json!({"findings":findings.iter().map(finding_json).collect::<Vec<_>>()})).unwrap());
        }
        _ => return Err("usage: openapi-auth-coverage-auditor <document.json> | --compare <before.json> <after.json>".into()),
    }
    Ok(())
}
fn finding_json(f: &openapi_auth_coverage_auditor::Finding) -> serde_json::Value {
    json!({"code":f.code,"severity":f.severity,"path":f.path,"method":f.method,"location":{"line":f.location.line,"column":f.location.column},"effective_policy":f.effective_policy,"message":f.message})
}
fn main() { if let Err(e) = run() { eprintln!("error: {e}"); process::exit(2); } }
