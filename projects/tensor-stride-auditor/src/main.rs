use std::{env, fs::File, io::Read, process::ExitCode};

const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

fn read_manifest(path: impl AsRef<std::path::Path>) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: tensor-stride-auditor <manifest.json>");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("usage: tensor-stride-auditor <manifest.json>");
        return ExitCode::from(2);
    }
    let result = read_manifest(path).and_then(|bytes| tensor_stride_auditor::analyze_json(&bytes));
    match result {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serializes")
            );
            if report.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            println!(
                "{{\"valid\":false,\"error\":{}}}",
                serde_json::to_string(&error).expect("error serializes")
            );
            ExitCode::from(2)
        }
    }
}
