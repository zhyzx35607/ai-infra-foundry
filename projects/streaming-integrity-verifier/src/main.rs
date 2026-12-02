use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::Read,
    path::PathBuf,
    process::ExitCode,
};
use streaming_integrity_verifier::{
    canonical_json, create_manifest, parse_manifest, verify, Options, SymlinkPolicy,
};

#[derive(Parser)]
#[command(
    name = "streaming-integrity-verifier",
    about = "Create and verify deterministic SHA-256 tree manifests"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Create {
        root: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long,default_value_t=1024*1024)]
        chunk_size: usize,
        #[arg(long,default_value_t=u64::MAX)]
        max_file_size: u64,
        #[arg(long, default_value_t = 1_000_000)]
        max_entries: usize,
        #[arg(long = "exclude")]
        exclusions: Vec<String>,
        #[arg(long,value_enum,default_value_t=SymlinkArg::Reject)]
        symlinks: SymlinkArg,
    },
    Verify {
        root: PathBuf,
        manifest: PathBuf,
        #[arg(long,default_value_t=1024*1024)]
        chunk_size: usize,
        #[arg(long,default_value_t=u64::MAX)]
        max_file_size: u64,
        #[arg(long, default_value_t = 1_000_000)]
        max_entries: usize,
        #[arg(long,default_value_t=64*1024*1024)]
        max_manifest_bytes: usize,
        #[arg(long = "exclude")]
        exclusions: Vec<String>,
        #[arg(long,value_enum,default_value_t=SymlinkArg::Reject)]
        symlinks: SymlinkArg,
    },
}
#[derive(Clone, Copy, Debug, ValueEnum)]
enum SymlinkArg {
    Reject,
    Ignore,
}
impl From<SymlinkArg> for SymlinkPolicy {
    fn from(v: SymlinkArg) -> Self {
        match v {
            SymlinkArg::Reject => Self::Reject,
            SymlinkArg::Ignore => Self::Ignore,
        }
    }
}
#[derive(Serialize)]
struct Envelope<T> {
    format_version: u32,
    result: T,
}
fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Create {
            root,
            output,
            chunk_size,
            max_file_size,
            max_entries,
            exclusions,
            symlinks,
        } => {
            let opts = Options {
                chunk_size,
                max_file_size,
                max_entries,
                exclusions,
                symlinks: symlinks.into(),
            };
            let manifest = create_manifest(&root, &opts)?;
            let bytes = canonical_json(&manifest)?;
            fs::write(output, &bytes)?;
            println!(
                "{}",
                serde_json::to_string(&Envelope {
                    format_version: 1,
                    result: manifest
                })?
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Verify {
            root,
            manifest,
            chunk_size,
            max_file_size,
            max_entries,
            max_manifest_bytes,
            exclusions,
            symlinks,
        } => {
            let mut data = Vec::new();
            File::open(manifest)?
                .take(max_manifest_bytes.saturating_add(1) as u64)
                .read_to_end(&mut data)?;
            let m = parse_manifest(&data, max_manifest_bytes, max_entries)?;
            let opts = Options {
                chunk_size,
                max_file_size,
                max_entries,
                exclusions,
                symlinks: symlinks.into(),
            };
            let result = verify(&root, &m, &opts)?;
            println!(
                "{}",
                serde_json::to_string(&Envelope {
                    format_version: 1,
                    result: &result
                })?
            );
            Ok(if result.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}
