use clap::{Parser, Subcommand};
use model_bundle_validator::{generate, parse_manifest, verify, Limits, TensorEntry};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Generate and verify content-addressed model artifact manifests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Hash a directory and emit a deterministic versioned manifest.
    Generate {
        directory: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        max_files: u64,
        #[arg(long, default_value_t = 1 << 40)]
        max_bytes: u64,
    },
    /// Verify a directory against a manifest JSON file (use - to read stdin).
    Verify {
        directory: PathBuf,
        manifest: PathBuf,
        #[arg(long, default_value_t = 100_000)]
        max_files: u64,
        #[arg(long, default_value_t = 1 << 40)]
        max_bytes: u64,
    },
}

fn run() -> Result<ExitCode, String> {
    let cli = Cli::parse();
    match cli.command {
        Command::Generate {
            directory,
            max_files,
            max_bytes,
        } => {
            let manifest = generate(
                &directory,
                Vec::<TensorEntry>::new(),
                Limits {
                    max_files,
                    max_bytes,
                },
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Verify {
            directory,
            manifest,
            max_files,
            max_bytes,
        } => {
            let mut source: Box<dyn Read> = if manifest.as_os_str() == "-" {
                Box::new(io::stdin())
            } else {
                Box::new(
                    fs::File::open(&manifest)
                        .map_err(|e| format!("{}: {}", manifest.display(), e))?,
                )
            };
            let mut json = String::new();
            source
                .read_to_string(&mut json)
                .map_err(|e| e.to_string())?;
            let manifest = parse_manifest(&json).map_err(|e| e.to_string())?;
            let result = verify(
                &directory,
                &manifest,
                Limits {
                    max_files,
                    max_bytes,
                },
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
            );
            Ok(if result.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{}", serde_json::json!({"error": message}));
            ExitCode::from(2)
        }
    }
}
