use oci_signature_verifier::manifest::verify_manifest;
use oci_signature_verifier::policy::{evaluate_policy, Decision, PolicyBundle, VerificationReport};
use serde::Serialize;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_BLOB_BYTES: u64 = 128 * 1024 * 1024;
const MAX_BLOB_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_BLOB_FILES: usize = 100_000;

#[derive(Serialize)]
struct CliFinding {
    code: &'static str,
    status: &'static str,
    message: String,
}

#[derive(Serialize)]
struct CliFailure {
    schema_version: u32,
    subject_digest: Option<String>,
    media_type: Option<String>,
    structural_status: &'static str,
    cryptographic_validity: &'static str,
    policy_authorization: &'static str,
    decision: &'static str,
    threshold: usize,
    cryptographically_valid_signatures: usize,
    valid_signatures: usize,
    findings: Vec<CliFinding>,
}

fn failure(code: &'static str, message: impl Into<String>) -> CliFailure {
    CliFailure {
        schema_version: 1,
        subject_digest: None,
        media_type: None,
        structural_status: "structurally_invalid",
        cryptographic_validity: "unknown",
        policy_authorization: "unknown",
        decision: "rejected",
        threshold: 0,
        cryptographically_valid_signatures: 0,
        valid_signatures: 0,
        findings: vec![CliFinding {
            code,
            status: "invalid",
            message: message.into(),
        }],
    }
}

fn usage() -> &'static str {
    "usage: oci-signature-verifier verify <policy-bundle.json> --manifest <manifest.json>"
}

fn parse_args() -> Result<(PathBuf, PathBuf), String> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("verify") {
        return Err(usage().to_owned());
    }
    let policy = args.next().ok_or_else(|| usage().to_owned())?;
    let mut manifest = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--manifest" => {
                if manifest.is_some() {
                    return Err("--manifest may be specified once".into());
                }
                manifest = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--manifest requires a path".to_owned())?,
                ));
            }
            _ => return Err(format!("unknown argument {arg:?}; {}", usage())),
        }
    }
    Ok((
        PathBuf::from(policy),
        manifest.ok_or_else(|| "--manifest is required".to_owned())?,
    ))
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if metadata.len() > limit {
        return Err(format!(
            "{} exceeds the {limit}-byte input limit",
            path.display()
        ));
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn blob_dir(manifest_path: &Path) -> Option<PathBuf> {
    let parent = manifest_path.parent()?;
    if parent.file_name().is_some_and(|name| name == "sha256") {
        return Some(parent.to_path_buf());
    }
    Some(parent.join("blobs").join("sha256"))
}

fn load_blobs(manifest_path: &Path) -> Result<HashMap<String, Vec<u8>>, String> {
    let Some(directory) = blob_dir(manifest_path) else {
        return Ok(HashMap::new());
    };
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(format!("{}: {error}", directory.display())),
    };
    let mut blobs = HashMap::new();
    let mut total = 0u64;
    let mut file_count = 0usize;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", directory.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        if !file_type.is_file() {
            continue;
        }
        file_count += 1;
        if file_count > MAX_BLOB_FILES {
            return Err(format!("blob directory exceeds {MAX_BLOB_FILES} files"));
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.len() != 64 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let path = entry.path();
        let metadata = entry
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if metadata.len() > MAX_BLOB_BYTES {
            return Err(format!(
                "{} exceeds the per-blob size limit",
                path.display()
            ));
        }
        total = total
            .checked_add(metadata.len())
            .ok_or_else(|| "blob size overflow".to_owned())?;
        if total > MAX_BLOB_TOTAL {
            return Err("blob directory exceeds the total size limit".into());
        }
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        blobs.insert(format!("sha256:{name}"), bytes);
    }
    Ok(blobs)
}

fn report_json<T: Serialize>(report: &T) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|e| format!("could not encode report: {e}"))
}

fn emit<T: Serialize>(report: &T) -> i32 {
    match report_json(report) {
        Ok(text) => println!("{text}"),
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    }
    2
}

fn main() {
    let (policy_path, manifest_path) = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            let report = failure("cli.invalid_arguments", error);
            std::process::exit(emit(&report));
        }
    };
    let policy_bytes = match read_limited(&policy_path, MAX_INPUT_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => std::process::exit(emit(&failure("policy.read_error", error))),
    };
    let bundle: PolicyBundle = match serde_json::from_slice(&policy_bytes) {
        Ok(bundle) => bundle,
        Err(error) => std::process::exit(emit(&failure("policy.invalid_json", error.to_string()))),
    };
    let manifest_bytes = match read_limited(&manifest_path, MAX_INPUT_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => std::process::exit(emit(&failure("manifest.read_error", error))),
    };
    let blobs = match load_blobs(&manifest_path) {
        Ok(blobs) => blobs,
        Err(error) => std::process::exit(emit(&failure("manifest.blob_read_error", error))),
    };
    let manifest = match verify_manifest(&manifest_bytes, &blobs) {
        Ok(manifest) => manifest,
        Err(error) => std::process::exit(emit(&failure("manifest.structurally_invalid", error))),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64;
    let mut report: VerificationReport = evaluate_policy(&bundle, &manifest, now);
    report
        .findings
        .sort_by(|a, b| (a.code, &a.message).cmp(&(b.code, &b.message)));
    let status = match report.decision {
        Decision::Authorized => 0,
        Decision::Unknown | Decision::Rejected => 1,
    };
    if let Err(error) = report_json(&report).map(|text| println!("{text}")) {
        eprintln!("{error}");
        std::process::exit(2);
    }
    std::process::exit(status);
}
