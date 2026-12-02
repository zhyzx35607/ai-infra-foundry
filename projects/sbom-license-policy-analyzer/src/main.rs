use clap::Parser;
use sbom_license_policy_analyzer::{analyze_bytes, Policy};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    process,
};

#[derive(Debug, Parser)]
#[command(about = "Analyze SBOM component licenses against an allow, deny, and review policy")]
struct Args {
    /// SPDX JSON or CycloneDX JSON file, or - for stdin
    input: PathBuf,
    /// Optional JSON policy file
    #[arg(long)]
    policy: Option<PathBuf>,
}

fn run() -> Result<(), String> {
    let args = Args::parse();
    let input = if args.input.as_os_str() == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        bytes
    } else {
        fs::read(&args.input).map_err(|error| format!("{}: {error}", args.input.display()))?
    };
    let policy = if let Some(path) = args.policy {
        let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_slice::<Policy>(&bytes)
            .map_err(|error| format!("invalid policy JSON: {error}"))?
    } else {
        Policy::default()
    };
    let report = analyze_bytes(&input, &policy).map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
