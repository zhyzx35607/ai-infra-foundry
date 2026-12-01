use clap::{Parser, Subcommand};
use content_addressed_cache::{Cache, Key};
use std::{
    fs::File,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Verified, content-addressed local artifact cache")]
struct Cli {
    #[arg(long, default_value = ".artifact-cache")]
    cache: PathBuf,
    #[arg(long, default_value_t = 4 * 1024 * 1024 * 1024u64)]
    max_object_size: u64,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Put {
        namespace: String,
        input: PathBuf,
        #[arg(long)]
        expected: Option<String>,
    },
    Get {
        key: String,
        output: PathBuf,
    },
    Verify {
        key: String,
    },
    Inspect,
    Prune {
        budget: u64,
    },
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "{{\"ok\":false,\"error\":{}}}",
                serde_json::to_string(&e.to_string())
                    .unwrap_or_else(|_| "\"unknown error\"".into())
            );
            ExitCode::FAILURE
        }
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let cache = Cache::open(cli.cache, cli.max_object_size)?;
    match cli.command {
        Command::Put {
            namespace,
            input,
            expected,
        } => {
            let expected = expected
                .map(|s| -> Result<Key, Box<dyn std::error::Error>> {
                    Ok(Key::from_digest(
                        hex::decode(s)?
                            .try_into()
                            .map_err(|_| "expected digest must be 32 bytes")?,
                    ))
                })
                .transpose()?;
            let file = File::open(input)?;
            let outcome = cache.put(&namespace, file, expected.as_ref())?;
            println!("{}", serde_json::to_string(&outcome)?);
        }
        Command::Get { key, output } => {
            let bytes = cache.get(&Key::from_digest(
                hex::decode(key)?
                    .try_into()
                    .map_err(|_| "key must be 32 bytes")?,
            ))?;
            let mut f = File::create(output)?;
            f.write_all(&bytes)?;
            println!("{{\"ok\":true,\"bytes\":{}}}", bytes.len());
        }
        Command::Verify { key } => {
            let result = cache.verify(&Key::from_digest(
                hex::decode(key)?
                    .try_into()
                    .map_err(|_| "key must be 32 bytes")?,
            ))?;
            println!("{}", serde_json::to_string(&result)?);
            if !result.valid {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "object is corrupt").into());
            }
        }
        Command::Inspect => println!("{}", serde_json::to_string(&cache.inspect()?)?),
        Command::Prune { budget } => println!("{}", serde_json::to_string(&cache.prune(budget)?)?),
    }
    Ok(())
}
