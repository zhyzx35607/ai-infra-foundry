use clap::Parser;
use std::{fs, path::PathBuf, process::ExitCode};
use tls_chain_policy_auditor::{audit, load_bundle, Limits};

#[derive(Parser)]
#[command(about = "Offline TLS certificate-chain policy auditor")]
struct Args {
    #[arg(long)]
    leaf: PathBuf,
    #[arg(long, required = true)]
    anchor: Vec<PathBuf>,
    #[arg(long)]
    intermediate: Vec<PathBuf>,
    #[arg(long)]
    hostname: String,
    #[arg(long, default_value = "2030-01-01T00:00:00Z")]
    at: String,
    #[arg(long, default_value_t = 128)]
    max_certificates: usize,
    #[arg(long, default_value_t = 12)]
    max_depth: usize,
    #[arg(long, default_value_t = 4 * 1024 * 1024)]
    max_encoded_bytes: usize,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let limits = Limits {
        max_certificates: args.max_certificates,
        max_depth: args.max_depth,
        max_encoded_bytes: args.max_encoded_bytes,
    };
    let result = (|| {
        let mut paths = std::iter::once(&args.leaf)
            .chain(args.anchor.iter())
            .chain(args.intermediate.iter());
        let total_bytes = paths.try_fold(0usize, |total, path| {
            let size = usize::try_from(fs::metadata(path)?.len()).unwrap_or(usize::MAX);
            Ok::<usize, std::io::Error>(total.saturating_add(size))
        })?;
        if total_bytes > limits.max_encoded_bytes {
            return Err(tls_chain_policy_auditor::AuditError::ByteLimit);
        }
        let (mut leafs, mut diagnostics) = load_bundle(&args.leaf, &limits)?;
        if leafs.len() != 1 {
            return Err(tls_chain_policy_auditor::AuditError::Input(
                "--leaf must contain exactly one unique certificate".into(),
            ));
        }
        let (anchors, anchor_diagnostics) = load_paths(&args.anchor, &limits)?;
        let (intermediates, intermediate_diagnostics) = load_paths(&args.intermediate, &limits)?;
        diagnostics.extend(anchor_diagnostics);
        diagnostics.extend(intermediate_diagnostics);

        let mut report = audit(
            leafs.remove(0),
            intermediates,
            anchors,
            &args.hostname,
            &args.at,
            &limits,
        )?;
        diagnostics.append(&mut report.findings);
        report.findings = diagnostics;
        report.valid = report
            .findings
            .iter()
            .all(|finding| matches!(finding.code.as_str(), "unrelated_data" | "unrelated_pem"));
        Ok(report)
    })();

    match result {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serialization")
            );
            if report.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({
                    "schema_version": 1,
                    "valid": false,
                    "findings": [{"code": error.code(), "message": error.to_string()}]
                })
            );
            ExitCode::from(2)
        }
    }
}

fn load_paths(
    paths: &[PathBuf],
    limits: &Limits,
) -> Result<
    (
        Vec<rustls_pki_types::CertificateDer<'static>>,
        Vec<tls_chain_policy_auditor::Finding>,
    ),
    tls_chain_policy_auditor::AuditError,
> {
    let mut certificates = Vec::new();
    let mut findings = Vec::new();
    for path in paths {
        let (mut parsed, mut diagnostics) = load_bundle(path, limits)?;
        certificates.append(&mut parsed);
        findings.append(&mut diagnostics);
    }
    Ok((certificates, findings))
}
