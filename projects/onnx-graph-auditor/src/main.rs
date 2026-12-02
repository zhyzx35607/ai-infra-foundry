use onnx_graph_auditor::{audit_file, Limits};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: onnx-graph-auditor MODEL.onnx [--json] [--max-file-bytes N] [--max-tensor-bytes N]");
        return ExitCode::from(2);
    };
    let mut limits = Limits::default();
    let mut json = false;
    let mut remaining = args;
    while let Some(arg) = remaining.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--max-file-bytes" | "--max-tensor-bytes" => {
                let Some(value) = remaining.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("invalid size limit for {arg}");
                    return ExitCode::from(2);
                };
                if arg == "--max-file-bytes" {
                    limits.file_bytes = value;
                } else {
                    limits.tensor_bytes = value;
                }
            }
            _ => {
                eprintln!("unknown option: {arg}");
                return ExitCode::from(2);
            }
        }
    }
    match audit_file(path, &limits) {
        Ok(report) if json => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            if report.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Ok(report) => {
            println!(
                "ONNX graph: {}",
                if report.valid { "valid" } else { "invalid" }
            );
            println!("Nodes: {}", report.summary.nodes);
            println!("Parameters: {}", report.summary.parameters);
            println!("Operators:");
            let mut ops: Vec<_> = report.summary.operators.iter().collect();
            ops.sort_by_key(|(name, _)| *name);
            for (op, count) in ops {
                println!("  {op}: {count}");
            }
            println!(
                "External tensor data: {}",
                report.summary.external_data.len()
            );
            for d in &report.diagnostics {
                println!("{} {} {}", d.code, d.path, d.message);
            }
            if report.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("cannot read model: {e}");
            ExitCode::from(2)
        }
    }
}
