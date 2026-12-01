use parquet_page_auditor::audit_path;
use std::{env, process::ExitCode};
fn main() -> ExitCode {
    let paths: Vec<String> = env::args().skip(1).collect();
    if paths.is_empty() || paths.iter().any(|p| p == "-h" || p == "--help") {
        eprintln!("Usage: parquet-page-auditor <file> [file ...] (one JSON object per line)");
        return if paths.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let mut failed = false;
    for path in paths {
        let output = match audit_path(&path) {
            Ok(r) => serde_json::to_value(r)
                .unwrap_or_else(|e| serde_json::json!({"file":path,"error":e.to_string()})),
            Err(e) => {
                serde_json::json!({"file":path,"error":e.to_string(),"diagnostics":[{"code":"PARQUET_IO_ERROR","severity":"error"}]})
            }
        };
        if output
            .get("diagnostics")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
            || output.get("error").is_some()
        {
            failed = true
        }
        println!("{}", output);
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
