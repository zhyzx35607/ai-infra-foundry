use oci_policy_engine::evaluate_files;
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mut manifest = None;
    let mut policy = None;
    let mut format = "text".to_string();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--manifest") => manifest = args.next().map(PathBuf::from),
            Some("--policy") => policy = args.next().map(PathBuf::from),
            Some("--format") => {
                format = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .unwrap_or_default()
            }
            _ => {
                usage();
                return ExitCode::from(2);
            }
        }
    }
    let (Some(manifest), Some(policy)) = (manifest, policy) else {
        usage();
        return ExitCode::from(2);
    };
    if format != "json" && format != "text" {
        usage();
        return ExitCode::from(2);
    }
    match evaluate_files(&manifest, &policy) {
        Ok(report) if format == "json" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serialization")
            );
            if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Ok(report) => {
            if report.passed {
                println!("PASS");
            } else {
                println!("FAIL ({} findings)", report.findings.len());
                for f in report.findings {
                    println!("{} [{}] {}", f.source, f.code, f.message);
                }
            }
            if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("oci-policy-engine: {error}");
            ExitCode::from(2)
        }
    }
}

fn usage() {
    eprintln!("usage: oci-policy-engine --manifest FILE --policy FILE [--format json|text]");
}
