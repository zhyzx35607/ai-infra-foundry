use rust_macro_cost_analyzer::{analyze, compare, json, read_document, AnalysisReport};
use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::process::ExitCode;

fn run() -> Result<(), String> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let report = match arguments.as_slice() {
        [path] => read_analysis(path)?.to_json(),
        [flag, path] if flag == "--input" => read_analysis(path)?.to_json(),
        [flag, baseline, candidate] if flag == "--compare" => {
            let baseline = read_analysis(baseline)?;
            let candidate = read_analysis(candidate)?;
            compare(&baseline, &candidate).to_json()
        }
        _ => {
            return Err(
                "usage: rust-macro-cost-analyzer [--input] INPUT.json | --compare BASELINE.json CANDIDATE.json"
                    .into(),
            )
        }
    };
    let mut output = json::pretty(&report);
    output.push('\n');
    io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .map_err(|error| format!("cannot write JSON output: {error}"))
}

fn read_analysis(path: &str) -> Result<AnalysisReport, String> {
    let file = File::open(path).map_err(|error| format!("cannot open {path}: {error}"))?;
    let input = read_document(file).map_err(|error| format!("invalid input {path}: {error}"))?;
    Ok(analyze(&input))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            ExitCode::FAILURE
        }
    }
}
