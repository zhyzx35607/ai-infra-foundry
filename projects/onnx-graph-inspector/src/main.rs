use onnx_graph_inspector::{inspect, Limits};
use std::{env, fs::File, process::ExitCode};

fn run() -> Result<bool, String> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or("usage: onnx-graph-inspector MODEL.onnx [--max-bytes N] [--max-nesting N] [--max-fields N] [--max-string-bytes N] [--max-diagnostics N]")?;
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        let raw = args
            .next()
            .ok_or_else(|| format!("{arg} requires a number"))?;
        match arg.as_str() {
            "--max-bytes" => limits.max_bytes = raw.parse().map_err(|_| "invalid --max-bytes")?,
            "--max-nesting" => {
                limits.max_nesting = raw.parse().map_err(|_| "invalid --max-nesting")?
            }
            "--max-fields" => {
                limits.max_fields = raw.parse().map_err(|_| "invalid --max-fields")?
            }
            "--max-string-bytes" => {
                limits.max_string_bytes = raw.parse().map_err(|_| "invalid --max-string-bytes")?
            }
            "--max-diagnostics" => {
                limits.max_diagnostics = raw.parse().map_err(|_| "invalid --max-diagnostics")?
            }
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    let report = inspect(
        File::open(&path).map_err(|e| format!("{path}: {e}"))?,
        &limits,
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(report.valid)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("onnx-graph-inspector: {e}");
            ExitCode::from(2)
        }
    }
}
