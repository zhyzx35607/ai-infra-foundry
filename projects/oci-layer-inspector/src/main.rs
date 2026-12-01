use clap::Parser;
use oci_layer_inspector::{analyze_layers, analyze_manifest, Limits};
use sha2::Digest;
use std::{collections::BTreeMap, fs, path::PathBuf};

#[derive(Parser)]
#[command(about = "Bounded OCI image layer filesystem analyzer")]
struct Args {
    input: PathBuf,
    #[arg(long, default_value_t = 64 * 1024 * 1024)]
    max_compressed: u64,
    #[arg(long, default_value_t = 512 * 1024 * 1024)]
    max_expanded: u64,
    #[arg(long, default_value_t = 100_000)]
    max_entries: usize,
}
fn main() {
    if let Err(error) = run() {
        eprintln!("oci-layer-inspector: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let limits = Limits {
        compressed_bytes: args.max_compressed,
        expanded_bytes: args.max_expanded,
        entries: args.max_entries,
        ..Limits::default()
    };
    let report = if args.input.is_dir() {
        if args.input.join("oci-layout").is_file() {
            analyze_oci_layout(&args.input, &limits)?
        } else {
            let manifest = fs::read(args.input.join("manifest.json"))?;
            let value: serde_json::Value = serde_json::from_slice(&manifest)?;
            let layers = value
                .as_array()
                .and_then(|a| a.first())
                .and_then(|v| v.get("Layers"))
                .and_then(|v| v.as_array())
                .ok_or("invalid docker archive manifest")?;
            let mut blobs = BTreeMap::new();
            let paths: Vec<_> = layers.iter().filter_map(|v| v.as_str()).collect();
            for (i, path) in paths.iter().enumerate() {
                blobs.insert(format!("sha256:{i}"), fs::read(args.input.join(path))?);
            }
            let generated = serde_json::json!({"layers": paths.iter().enumerate().map(|(i,_)| serde_json::json!({"digest": format!("sha256:{i}")})).collect::<Vec<_>>()});
            analyze_manifest(&serde_json::to_vec(&generated)?, &blobs, &limits)?
        }
    } else {
        let bytes = fs::read(&args.input)?;
        analyze_layers([Ok(bytes.as_slice())], &limits)?
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn analyze_oci_layout(
    root: &std::path::Path,
    limits: &Limits,
) -> Result<oci_layer_inspector::Report, Box<dyn std::error::Error>> {
    let index: serde_json::Value = serde_json::from_slice(&fs::read(root.join("index.json"))?)?;
    let descriptor = index
        .get("manifests")
        .and_then(serde_json::Value::as_array)
        .and_then(|manifests| manifests.first())
        .ok_or("OCI index has no manifests")?;
    let manifest_digest = descriptor
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .ok_or("invalid OCI manifest descriptor")?;
    let manifest = read_oci_blob(root, manifest_digest)?;
    let manifest_value: serde_json::Value = serde_json::from_slice(&manifest)?;
    let config_digest = manifest_value
        .get("config")
        .and_then(|config| config.get("digest"))
        .and_then(serde_json::Value::as_str)
        .ok_or("OCI manifest has no config descriptor")?;
    let _config = read_oci_blob(root, config_digest)?;
    let layers = manifest_value
        .get("layers")
        .and_then(serde_json::Value::as_array)
        .ok_or("OCI manifest has no layers")?;
    let mut blobs = BTreeMap::new();
    for layer in layers {
        let digest = layer
            .get("digest")
            .and_then(serde_json::Value::as_str)
            .ok_or("invalid OCI layer descriptor")?;
        blobs.insert(digest.to_owned(), read_oci_blob(root, digest)?);
    }
    Ok(analyze_manifest(&manifest, &blobs, limits)?)
}

fn read_oci_blob(
    root: &std::path::Path,
    digest: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (algorithm, encoded) = digest.split_once(':').ok_or("invalid OCI digest")?;
    if algorithm != "sha256"
        || encoded.len() != 64
        || !encoded.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("unsupported or invalid OCI digest".into());
    }
    let bytes = fs::read(root.join("blobs").join(algorithm).join(encoded))?;
    let actual = format!(
        "{}:{}",
        algorithm,
        hex::encode(sha2::Sha256::digest(&bytes))
    );
    if actual != digest {
        return Err(format!("digest mismatch: expected {digest}, got {actual}").into());
    }
    Ok(bytes)
}
