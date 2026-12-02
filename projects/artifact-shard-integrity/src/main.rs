use artifact_shard_integrity::{verify, Manifest, MAX_MANIFEST_BYTES};
use clap::Parser;
use std::{fs::File, io::Read, path::PathBuf, process::ExitCode};
#[derive(Parser)]
#[command(about = "Stream-verify versioned artifact shard manifests")]
struct Args {
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    root: PathBuf,
}
fn run() -> Result<bool, String> {
    let a = Args::parse();
    let f = File::open(a.manifest).map_err(|_| "cannot open manifest".to_owned())?;
    let mut bytes = Vec::new();
    f.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read manifest".to_owned())?;
    let m = Manifest::parse(&bytes).map_err(|_| "invalid manifest".to_owned())?;
    let r = verify(&m, &a.root);
    println!(
        "{}",
        serde_json::to_string_pretty(&r).map_err(|_| "cannot serialize report".to_owned())?
    );
    Ok(r.complete)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
