use clap::Parser;
use oci_overlay_merger::{apply_layers, parse_jsonl, MAX_MANIFEST_BYTES};
use std::{fs, io::{self, Read}, process};

#[derive(Parser)]
#[command(about = "Apply bounded OCI layer manifests and emit an effective filesystem index")]
struct Args { #[arg(value_name = "JSONL", default_value = "-")] manifest: String }

fn run() -> Result<(), String> {
    let args = Args::parse();
    let bytes = if args.manifest == "-" {
        let mut bytes = Vec::new();
        io::stdin().take((MAX_MANIFEST_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        bytes
    } else { fs::read(&args.manifest).map_err(|e| e.to_string())? };
    let result = apply_layers(&parse_jsonl(&bytes)?);
    println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
    Ok(())
}
fn main() { if let Err(e) = run() { eprintln!("error: {e}"); process::exit(1); } }
