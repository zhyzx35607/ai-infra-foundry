use std::env;
use std::fs;
use std::io::{self, Read};
use std::process::ExitCode;
use syscall_policy_analyzer::{analyze, parse_policy, report_json, MAX_INPUT_BYTES};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("analyze") {
        return Err("usage: syscall-policy-analyzer analyze <policy.json|->".into());
    }
    let path = args
        .next()
        .ok_or_else(|| "missing policy path".to_string())?;
    if args.next().is_some() {
        return Err("unexpected extra arguments".into());
    }
    let input = if path == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| format!("policy is not UTF-8: {e}"))?
    } else {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    };
    let policy = parse_policy(&input)?;
    println!("{}", report_json(&analyze(&policy))?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
