use clap::{Parser, Subcommand};
use repro_build_attestor::compare::compare;
use repro_build_attestor::{
    canonical_json, compact_json, create_attestation, sign_attestation, validate_attestation,
    verify_attestation, Attestation, Manifest,
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, env, fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "repro-build-attestor",
    about = "Create, sign, verify, compare, and export reproducible build attestations"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Hash source and artifact trees and compile a canonical manifest claim.
    Create {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        source_root: Option<PathBuf>,
        #[arg(long)]
        artifact_root: Option<PathBuf>,
        /// Read a named environment variable and add it to the allowlist.
        #[arg(long = "env", value_name = "NAME")]
        environment: Vec<String>,
        /// Record an explicit allowlisted environment value as KEY=VALUE.
        #[arg(long = "env-value", value_name = "KEY=VALUE")]
        environment_values: Vec<String>,
        /// Set compiler/toolchain metadata as KEY=VALUE.
        #[arg(long = "toolchain", value_name = "KEY=VALUE")]
        toolchain: Vec<String>,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Sign the stable attestation claim using a local 32-byte hexadecimal seed file.
    Sign {
        attestation: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Validate the manifest digest and verify its local Ed25519 signature.
    Verify { attestation: PathBuf },
    /// Classify and report pairwise reproducibility differences.
    Compare { left: PathBuf, right: PathBuf },
    /// Export an attestation as compact JSON by default.
    Export {
        attestation: PathBuf,
        /// Emit readable indented JSON instead of compact JSON.
        #[arg(long)]
        pretty: bool,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

fn read_manifest(path: &PathBuf) -> Result<Manifest, String> {
    let data = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_slice(&data).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_attestation(path: &PathBuf) -> Result<Attestation, String> {
    let data = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let attestation: Attestation =
        serde_json::from_slice(&data).map_err(|error| format!("{}: {error}", path.display()))?;
    validate_attestation(&attestation).map_err(|error| error.to_string())?;
    Ok(attestation)
}

fn parse_pair(value: &str) -> Result<(String, String), String> {
    let (key, value) = value
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got {value:?}"))?;
    if key.is_empty() {
        return Err("metadata key cannot be empty".into());
    }
    Ok((key.to_owned(), value.to_owned()))
}

fn write_or_print(path: Option<PathBuf>, contents: &str) -> Result<(), String> {
    if let Some(path) = path {
        fs::write(&path, contents).map_err(|error| format!("{}: {error}", path.display()))
    } else {
        println!("{contents}");
        Ok(())
    }
}

#[derive(Serialize)]
struct VerificationReport<'a> {
    valid: bool,
    manifest_sha256: &'a str,
    algorithm: &'a str,
    public_key: &'a str,
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.command {
        Command::Create {
            spec,
            source_root,
            artifact_root,
            environment,
            environment_values,
            toolchain,
            output,
        } => {
            let mut manifest = read_manifest(&spec)?;
            for name in environment {
                if name.is_empty() {
                    return Err("environment variable name cannot be empty".into());
                }
                let value = env::var(&name).map_err(|_| {
                    format!("allowlisted environment variable is unset or non-UTF-8: {name}")
                })?;
                manifest.environment_allowlist.push(name.clone());
                manifest.environment.insert(name, Value::String(value));
            }
            let mut seen_environment = BTreeMap::new();
            for pair in environment_values {
                let (key, value) = parse_pair(&pair)?;
                if seen_environment.insert(key.clone(), ()).is_some() {
                    return Err(format!("duplicate environment value for {key}"));
                }
                manifest.environment_allowlist.push(key.clone());
                manifest.environment.insert(key, Value::String(value));
            }
            for pair in toolchain {
                let (key, value) = parse_pair(&pair)?;
                manifest.toolchain.insert(key, Value::String(value));
            }
            manifest.environment_allowlist.sort();
            manifest.environment_allowlist.dedup();
            let attestation =
                create_attestation(manifest, source_root.as_deref(), artifact_root.as_deref())
                    .map_err(|error| error.to_string())?;
            write_or_print(
                output,
                &canonical_json(&attestation).map_err(|e| e.to_string())?,
            )
        }
        Command::Sign {
            attestation,
            key,
            output,
        } => {
            let mut attestation_value = read_attestation(&attestation)?;
            let seed =
                fs::read_to_string(&key).map_err(|error| format!("{}: {error}", key.display()))?;
            sign_attestation(&mut attestation_value, seed.trim())
                .map_err(|error| error.to_string())?;
            write_or_print(
                output,
                &canonical_json(&attestation_value).map_err(|error| error.to_string())?,
            )
        }
        Command::Verify { attestation } => {
            let value = read_attestation(&attestation)?;
            verify_attestation(&value).map_err(|error| error.to_string())?;
            let signature = value
                .signature
                .as_ref()
                .expect("verification requires a signature");
            println!(
                "{}",
                compact_json(&VerificationReport {
                    valid: true,
                    manifest_sha256: &value.manifest_sha256,
                    algorithm: &signature.algorithm,
                    public_key: &signature.public_key,
                })
                .map_err(|error| error.to_string())?
            );
            Ok(())
        }
        Command::Compare { left, right } => {
            let left = read_attestation(&left)?;
            let right = read_attestation(&right)?;
            let report = compare(&left, &right);
            println!(
                "{}",
                compact_json(&report).map_err(|error| error.to_string())?
            );
            Ok(())
        }
        Command::Export {
            attestation,
            pretty,
            output,
        } => {
            let value = read_attestation(&attestation)?;
            let json = if pretty {
                canonical_json(&value)
            } else {
                compact_json(&value)
            }
            .map_err(|error| error.to_string())?;
            write_or_print(output, &json)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("repro-build-attestor: {error}");
            ExitCode::FAILURE
        }
    }
}
