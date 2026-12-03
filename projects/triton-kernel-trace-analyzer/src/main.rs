use std::env;
use std::fs::File;
use std::io;
use triton_kernel_trace_analyzer::{analyze_reader, Limits};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut format = "json".to_string();
    let mut path = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--format" => {
                format = args
                    .next()
                    .ok_or_else(|| "--format requires json or text".to_string())?;
                if format != "json" && format != "text" {
                    return Err("--format requires json or text".into());
                }
            }
            "-h" | "--help" => {
                println!("Usage: triton-trace [--format json|text] <manifest.json|->");
                return Ok(());
            }
            value if path.is_none() => path = Some(value.to_string()),
            _ => return Err("provide one manifest path, with optional --format json|text".into()),
        }
    }
    let path = path.ok_or_else(|| "manifest path is required (use - for stdin)".to_string())?;
    let report = if path == "-" {
        let stdin = io::stdin();
        analyze_reader(stdin.lock(), &Limits::default())?
    } else {
        let file = File::open(&path).map_err(|error| format!("cannot open {path}: {error}"))?;
        analyze_reader(file, &Limits::default())?
    };
    if format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "Kernel {}: {} launch(es), {} program(s), {} thread(s)/block",
            report.kernel, report.launches, report.total_programs, report.threads_per_block
        );
        println!(
            "Estimated {} FLOPs, {} global bytes, intensity {:.4} FLOP/byte",
            report.estimated_flops,
            report.estimated_global_bytes,
            report.arithmetic_intensity_flops_per_byte
        );
        for access in report.accesses {
            let kind = match access.kind {
                triton_kernel_trace_analyzer::AccessKind::Read => "read",
                triton_kernel_trace_analyzer::AccessKind::Write => "write",
            };
            println!("{} {}: {} transactions, {:.1}% useful-byte efficiency ({} useful / {} transferred bytes)", kind, access.name, access.transactions, access.efficiency * 100.0, access.useful_bytes, access.transferred_bytes);
        }
        for diagnostic in report.diagnostics {
            println!("note: {diagnostic}");
        }
    }
    Ok(())
}
