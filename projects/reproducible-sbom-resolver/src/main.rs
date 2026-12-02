use clap::Parser;
use reproducible_sbom_resolver::{resolve_path, run_request, serialize, Request};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "sbom-resolver",
    about = "Resolve lockfiles into deterministic dependency graphs and SBOMs"
)]
struct Args {
    /// Cargo.lock, package-lock.json, or a versioned JSON request file
    input: PathBuf,
    /// Output format: graph, cyclonedx, or spdx
    #[arg(short, long, default_value = "graph")]
    format: String,
    /// Manifest matching the lockfile, when available
    #[arg(short, long)]
    manifest: Option<PathBuf>,
}
fn main() {
    let args = Args::parse();
    let result = if args.input.extension().and_then(|x| x.to_str()) == Some("json")
        && args.manifest.is_none()
        && args.format == "graph"
        && args.input.file_name().and_then(|n| n.to_str()) == Some("request.json")
    {
        std::fs::read_to_string(&args.input)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Request>(&s).map_err(|e| e.to_string()))
            .and_then(|r| {
                run_request(
                    r,
                    args.input
                        .parent()
                        .unwrap_or_else(|| std::path::Path::new(".")),
                )
            })
    } else {
        resolve_path(&args.input, args.manifest.as_deref())
            .and_then(|g| serialize(&g, &args.format))
    };
    match result {
        Ok(output) => {
            println!("{output}");
        }
        Err(error) => {
            eprintln!("sbom-resolver: {error}");
            std::process::exit(2);
        }
    }
}
