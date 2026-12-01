use clap::{Parser, Subcommand};
use inference_provenance::{
    evaluate_policy, generate_signing_key, parse_public_key, parse_signing_key, public_key_hex,
    sign, verify, Artifact, ExecutionMetadata, Manifest, Policy, Runtime, SignedManifest,
    MANIFEST_VERSION,
};
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::PathBuf};

#[derive(Parser)]
#[command(about = "Create, sign, verify, and evaluate inference provenance manifests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Create {
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        model: String,
        #[arg(long)]
        tokenizer: String,
        #[arg(long)]
        template: String,
        #[arg(long)]
        runtime: String,
        #[arg(long, default_value = "unknown")]
        runtime_version: String,
        #[arg(long)]
        execution_id: String,
        #[arg(long)]
        started_at: String,
        #[arg(long, default_value_t = 0)]
        input_tokens: u64,
        #[arg(long, default_value_t = 0)]
        output_tokens: u64,
    },
    Keygen {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        key_id: String,
    },
    Sign {
        manifest: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        key_id: String,
        #[arg(short, long)]
        output: PathBuf,
    },
    Verify {
        signed: PathBuf,
        #[arg(long)]
        keys: PathBuf,
    },
    Policy {
        signed: PathBuf,
        policy: PathBuf,
    },
}
fn read<T: serde::de::DeserializeOwned>(path: &PathBuf) -> Result<T, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), Box<dyn std::error::Error>> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}
fn emit<T: Serialize>(value: &T) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Create {
            output,
            model,
            tokenizer,
            template,
            runtime,
            runtime_version,
            execution_id,
            started_at,
            input_tokens,
            output_tokens,
        } => {
            let artifacts = [
                ("model", model),
                ("tokenizer", tokenizer),
                ("prompt_template", template),
            ]
            .into_iter()
            .map(
                |(kind, file)| -> Result<Artifact, Box<dyn std::error::Error>> {
                    let bytes = fs::read(&file)?;
                    Ok(Artifact {
                        kind: kind.into(),
                        name: file,
                        sha256: inference_provenance::digest_bytes(&bytes),
                    })
                },
            )
            .collect::<Result<Vec<_>, _>>()?;
            let manifest = Manifest {
                version: MANIFEST_VERSION,
                artifacts,
                runtime: Runtime {
                    name: runtime,
                    version: runtime_version,
                    config: BTreeMap::new(),
                },
                parents: vec![],
                execution: ExecutionMetadata {
                    execution_id,
                    started_at,
                    input_tokens,
                    output_tokens,
                    request_tag: None,
                },
            };
            write(&output, &manifest)?;
            emit(&manifest)?;
        }
        Command::Keygen { output, key_id } => {
            let key = generate_signing_key();
            let record = serde_json::json!({"key_id":key_id,"private_key":hex::encode(key.to_bytes()),"public_key":public_key_hex(&key.verifying_key())});
            write(&output, &record)?;
            emit(
                &serde_json::json!({"key_id":key_id,"public_key":public_key_hex(&key.verifying_key())}),
            )?;
        }
        Command::Sign {
            manifest,
            key,
            key_id,
            output,
        } => {
            let m: Manifest = read(&manifest)?;
            let raw: serde_json::Value = read(&key)?;
            let secret = raw
                .get("private_key")
                .and_then(|v| v.as_str())
                .ok_or("key file requires private_key")?;
            let signed = sign(m, key_id, &parse_signing_key(secret)?)?;
            write(&output, &signed)?;
            emit(&signed)?;
        }
        Command::Verify { signed, keys } => {
            let signed: SignedManifest = read(&signed)?;
            let raw: BTreeMap<String, String> = read(&keys)?;
            let trusted = raw
                .into_iter()
                .map(|(id, key)| Ok((id, parse_public_key(&key)?)))
                .collect::<Result<BTreeMap<_, _>, inference_provenance::ProvenanceError>>()?;
            match verify(&signed, &trusted) {
                Ok(()) => emit(&serde_json::json!({"valid":true,"key_id":signed.key_id}))?,
                Err(e) => {
                    emit(&serde_json::json!({"valid":false,"error":e.to_string()}))?;
                    std::process::exit(2);
                }
            }
        }
        Command::Policy { signed, policy } => {
            let signed: SignedManifest = read(&signed)?;
            let policy: Policy = read(&policy)?;
            let report = evaluate_policy(&signed, &policy);
            emit(&report)?;
            if !report.allowed {
                std::process::exit(3);
            }
        }
    }
    Ok(())
}
