use clap::Parser;
use oci_signature_envelope_verifier::{
    load_json, parse_envelope, verify, Envelope, Policy, Report, MAX_ENVELOPE_BYTES,
    MAX_PAYLOAD_BYTES, MAX_POLICY_BYTES,
};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(about = "Verify an offline OCI-style artifact signature envelope")]
struct Args {
    #[arg(long)]
    envelope: PathBuf,
    #[arg(long)]
    payload: PathBuf,
    #[arg(long)]
    policy: PathBuf,
}
fn fail(message: String) -> ExitCode {
    let report = Report {
        accepted: false,
        parse: oci_signature_envelope_verifier::Outcome::Fail,
        integrity: oci_signature_envelope_verifier::Outcome::NotChecked,
        signature: oci_signature_envelope_verifier::Outcome::NotChecked,
        authorization: oci_signature_envelope_verifier::Outcome::NotChecked,
        details: vec![message],
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serialization")
    );
    ExitCode::from(2)
}
fn run(args: Args) -> Result<Report, String> {
    let bytes = fs::read(&args.envelope).map_err(|e| format!("cannot read envelope: {e}"))?;
    if bytes.len() > MAX_ENVELOPE_BYTES {
        return Err("envelope exceeds size limit".into());
    }
    let envelope: Envelope = parse_envelope(&bytes).map_err(|e| e.to_string())?;
    let policy: Policy = load_json(&args.policy, MAX_POLICY_BYTES)
        .map_err(|e| format!("cannot parse policy: {e}"))?;
    let payload = fs::read(&args.payload).map_err(|e| format!("cannot read payload: {e}"))?;
    if payload.len() as u64 > MAX_PAYLOAD_BYTES {
        return Err("payload exceeds size limit".into());
    }
    Ok(verify(&envelope, &payload, &policy))
}
fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serialization")
            );
            if report.accepted {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(message) => fail(message),
    }
}
