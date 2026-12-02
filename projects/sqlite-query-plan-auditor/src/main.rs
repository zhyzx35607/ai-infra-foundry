use sqlite_query_plan_auditor::compare_inputs;
use std::fs;
use std::io::{self, Read};

fn read_source(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut input = String::new();
        io::stdin()
            .take(1_048_577)
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        Ok(input)
    } else {
        let metadata = fs::metadata(path).map_err(|e| format!("cannot inspect {path}: {e}"))?;
        if metadata.len() > 1_048_576 {
            return Err(format!("{path} exceeds 1048576 bytes"));
        }
        fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 2 {
        return Err(
            "usage: sqlite-query-plan-auditor BEFORE_PLAN AFTER_PLAN (use - for stdin)".into(),
        );
    }
    let before = read_source(&args[0])?;
    let after = read_source(&args[1])?;
    let audit = compare_inputs(&before, &after)?;
    let output = serde_json::to_string_pretty(&audit).map_err(|e| e.to_string())?;
    println!("{output}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
