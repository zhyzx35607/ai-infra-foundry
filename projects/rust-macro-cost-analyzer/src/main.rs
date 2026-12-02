use rust_macro_cost_analyzer::{analyze, compare, read_document};
use std::{
    env,
    fs::File,
    io::{self, Write},
    process::ExitCode,
};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (mode, paths): (&str, &[String]) = match args.as_slice() {
        [path] => ("analyze", std::slice::from_ref(path)),
        [flag, path] if flag == "--input" => ("analyze", std::slice::from_ref(path)),
        [flag, left, right] if flag == "--compare" => ("compare", &[left.clone(), right.clone()]),
        _ => return Err("usage: rust-macro-cost-analyzer [--input] INPUT.json | --compare BASELINE.json CANDIDATE.json".into()),
    };
    let read = |path: &str| -> Result<_, String> {
        let file = File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
        read_document(file).map_err(|e| format!("invalid input {path}: {e}"))
    };
    let result = if mode == "analyze" {
        serde_json::to_value(analyze(&read(&paths[0])?))
    } else {
        let before = analyze(&read(&paths[0])?);
        let after = analyze(&read(&paths[1])?);
        serde_json::to_value(compare(&before, &after))
    }
    .map_err(|e| format!("cannot serialize report: {e}"))?;
    let stdout = io::stdout();
    let mut out = stdout.lock();
    serde_json::to_writer_pretty(&mut out, &result)
        .map_err(|e| format!("cannot write report: {e}"))?;
    writeln!(out).map_err(|e| format!("cannot write report: {e}"))?;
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
