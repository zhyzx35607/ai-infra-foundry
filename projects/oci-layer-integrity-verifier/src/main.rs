use oci_layer_integrity_verifier::{audit_with_policy, Limits, Policy};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut layout = None;
    let mut limits = Limits::default();
    let mut policy = Policy::default();
    let mut fail_on_findings = false;
    while let Some(arg) = args.next() {
        let value = |args: &mut std::iter::Skip<std::env::Args>, name: &str| -> String {
            args.next().unwrap_or_else(|| {
                eprintln!("missing value for {name}");
                std::process::exit(2)
            })
        };
        match arg.as_str() {
            "--layout" => layout = Some(PathBuf::from(value(&mut args, "--layout"))),
            "--max-manifest-bytes" => {
                limits.max_manifest_bytes = parse(&value(&mut args, "--max-manifest-bytes"))
            }
            "--max-compressed-bytes" => {
                limits.max_compressed_bytes = parse(&value(&mut args, "--max-compressed-bytes"))
            }
            "--max-expanded-bytes" => {
                limits.max_expanded_bytes = parse(&value(&mut args, "--max-expanded-bytes"))
            }
            "--max-entries" => limits.max_entries = parse(&value(&mut args, "--max-entries")),
            "--max-path-bytes" => {
                limits.max_path_bytes = parse(&value(&mut args, "--max-path-bytes"))
            }
            "--max-compression-ratio" => {
                limits.max_compression_ratio = parse(&value(&mut args, "--max-compression-ratio"))
            }
            "--max-layer-growth-bytes" => {
                policy.max_layer_expanded_bytes =
                    Some(parse(&value(&mut args, "--max-layer-growth-bytes")))
            }
            "--fail-on-findings" => fail_on_findings = true,
            "--help" | "-h" => {
                println!(
                    "Usage: oci-layer-integrity-verifier --layout PATH [--fail-on-findings] [resource limits]"
                );
                return;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(layout) = layout else {
        eprintln!("--layout is required");
        std::process::exit(2);
    };
    match audit_with_policy(&layout, &limits, &policy) {
        Ok(report) => {
            let has_findings = !report.findings.is_empty();
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
            if fail_on_findings && has_findings {
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("oci-layer-integrity-verifier: {error}");
            std::process::exit(1);
        }
    }
}
fn parse<T: std::str::FromStr>(value: &str) -> T {
    value.parse().unwrap_or_else(|_| {
        eprintln!("invalid numeric limit {value:?}");
        std::process::exit(2)
    })
}
