use clap::Parser;
use oci_layer_forensics::{analyze_layers, analyze_manifest, Limits};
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
        eprintln!("oci-layer-forensics: {error}");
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
    } else {
        let bytes = fs::read(&args.input)?;
        analyze_layers([Ok(bytes.as_slice())], &limits)?
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
