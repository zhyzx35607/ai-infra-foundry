use protocol_conformance_runner::{compare_reports, parse_scenario, run, CapturedAdapter};
use std::{env, fs, process::ExitCode};

fn execute() -> Result<bool, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("validate") if args.len() == 2 => {
            let input = fs::read_to_string(&args[1]).map_err(|e| e.to_string())?;
            parse_scenario(&input)?;
            println!("valid");
            Ok(true)
        }
        Some("run") if args.len() == 4 => {
            let scenario = parse_scenario(&fs::read_to_string(&args[1]).map_err(|e| e.to_string())?)?;
            let mut adapter = CapturedAdapter::from_path(&args[2])?;
            let report = run(&scenario, &mut adapter, 1_048_576);
            fs::write(&args[3], serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            Ok(report.passed)
        }
        Some("compare") if args.len() == 3 => {
            let baseline: protocol_conformance_runner::Report = serde_json::from_slice(&fs::read(&args[1]).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            let candidate: protocol_conformance_runner::Report = serde_json::from_slice(&fs::read(&args[2]).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            let result = compare_reports(&baseline, &candidate);
            println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
            Ok(result["compatible"] == true)
        }
        _ => Err("usage: protocol-conformance-runner validate SCENARIO | run SCENARIO CAPTURES REPORT | compare BASELINE REPORT".into()),
    }
}

fn main() -> ExitCode {
    match execute() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
