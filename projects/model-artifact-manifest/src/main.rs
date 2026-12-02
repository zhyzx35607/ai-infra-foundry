use clap::{Parser, Subcommand};
use model_artifact_manifest::{
    create_manifest, validate_manifest, verify_inventory, Manifest, Registry,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "model-artifact-manifest",
    version,
    about = "Content-addressed model artifact manifests"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Create {
        root: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        registry: Option<PathBuf>,
        #[arg(long)]
        metadata: Option<PathBuf>,
    },
    Verify {
        root: PathBuf,
        manifest: PathBuf,
    },
    Inspect {
        manifest: PathBuf,
    },
    Compare {
        left: PathBuf,
        right: PathBuf,
    },
}

#[derive(Serialize)]
struct Output<T> {
    format_version: u32,
    result: T,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Create {
            root,
            output,
            registry,
            metadata,
        } => {
            let metadata = match metadata {
                Some(path) => {
                    serde_json::from_slice::<BTreeMap<String, serde_json::Value>>(&fs::read(path)?)?
                }
                None => BTreeMap::new(),
            };
            let manifest = create_manifest(&root, metadata)?;
            write_json(&output, &manifest)?;
            if let Some(path) = registry {
                let mut index = Registry::open(&path)?;
                index
                    .insert(manifest.clone())
                    .map_err(std::io::Error::other)?;
                index.save(&path)?;
            }
            print_json(&Output {
                format_version: 1,
                result: manifest,
            })?;
        }
        Command::Verify { root, manifest } => {
            let manifest: Manifest = serde_json::from_slice(&fs::read(manifest)?)?;
            validate_manifest(&manifest).map_err(std::io::Error::other)?;
            let result = verify_inventory(&root, &manifest);
            let valid = result.valid;
            print_json(&Output {
                format_version: 1,
                result,
            })?;
            if !valid {
                std::process::exit(1);
            }
        }
        Command::Inspect { manifest } => {
            let value: Manifest = serde_json::from_slice(&fs::read(manifest)?)?;
            validate_manifest(&value).map_err(std::io::Error::other)?;
            print_json(&Output {
                format_version: 1,
                result: value,
            })?;
        }
        Command::Compare { left, right } => {
            let a: Manifest = serde_json::from_slice(&fs::read(left)?)?;
            let b: Manifest = serde_json::from_slice(&fs::read(right)?)?;
            validate_manifest(&a).map_err(std::io::Error::other)?;
            validate_manifest(&b).map_err(std::io::Error::other)?;
            let left_files: BTreeMap<_, _> = a.files.iter().map(|f| (&f.path, f)).collect();
            let right_files: BTreeMap<_, _> = b.files.iter().map(|f| (&f.path, f)).collect();
            let added: Vec<_> = right_files
                .keys()
                .filter(|path| !left_files.contains_key(*path))
                .map(|path| (*path).clone())
                .collect();
            let removed: Vec<_> = left_files
                .keys()
                .filter(|path| !right_files.contains_key(*path))
                .map(|path| (*path).clone())
                .collect();
            let changed: Vec<_> = left_files
                .iter()
                .filter_map(|(path, old)| {
                    right_files
                        .get(path)
                        .filter(|new| *old != **new)
                        .map(|_| (*path).clone())
                })
                .collect();
            print_json(&Output {
                format_version: 1,
                result: serde_json::json!({ "left_content_id": a.content_id, "right_content_id": b.content_id, "same_identity": a.content_id == b.content_id, "added": added, "removed": removed, "changed": changed, "metadata_changed": a.metadata != b.metadata }),
            })?;
        }
    }
    Ok(())
}

fn write_json(path: &PathBuf, value: &impl Serialize) -> Result<(), Box<dyn std::error::Error>> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

fn print_json(value: &impl Serialize) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
