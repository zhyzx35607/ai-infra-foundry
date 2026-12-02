use clap::Parser;
use std::{fs, path::PathBuf, process::ExitCode};
use tls_chain_verifier::{load_bundle, verify, Limits};

#[derive(Parser)]
#[command(about = "Offline deterministic TLS certificate chain verifier")]
struct Args {
    #[arg(long)]
    leaf: PathBuf,
    #[arg(long, required = true)]
    anchor: Vec<PathBuf>,
    #[arg(long)]
    intermediate: Vec<PathBuf>,
    #[arg(long)]
    hostname: String,
    #[arg(long, default_value = "2026-01-01T00:00:00Z")]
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
        let mut input_paths = std::iter::once(&args.leaf)
            .chain(args.anchor.iter())
            .chain(args.intermediate.iter());
        let total_bytes = input_paths.try_fold(0usize, |total, path| {
            let size = usize::try_from(fs::metadata(path)?.len()).unwrap_or(usize::MAX);
            Ok::<usize, std::io::Error>(total.saturating_add(size))
        })?;
        if total_bytes > limits.max_encoded_bytes {
            return Err(tls_chain_verifier::VerifyError::ByteLimit);
        }
        let mut anchors = Vec::new();
        for path in args.anchor {
            anchors.extend(load_bundle(&path, &limits)?);
        }
        let mut intermediates = Vec::new();
        for path in args.intermediate {
            intermediates.extend(load_bundle(&path, &limits)?);
        }
        let leafs = load_bundle(&args.leaf, &limits)?;
        if leafs.len() != 1 {
            return Err(tls_chain_verifier::VerifyError::Bundle(
                "--leaf must contain exactly one certificate".into(),
            ));
        }
        verify(
            leafs.into_iter().next().expect("one leaf checked"),
            intermediates,
            anchors,
            &args.hostname,
            &args.at,
            &limits,
        )
    })();
    match result {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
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
                serde_json::json!({"valid":false,"diagnostics":[{"code":"input_error","message":error.to_string()}]})
            );
            ExitCode::from(2)
        }
    }
}
