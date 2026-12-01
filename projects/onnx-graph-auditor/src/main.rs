use onnx_graph_auditor::{audit_file, Limits};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: onnx-graph-auditor MODEL.onnx [--json]");
        return ExitCode::from(2);
    };
    let json = args.any(|a| a == "--json");
    match audit_file(path, &Limits::default()) {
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
