use anyhow::Result;
use clap::{Parser, Subcommand};
use forge_cli::Session;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "forge", about = "Terminal coding agent session tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Replay { session: PathBuf },
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Replay { session } => {
            for event in Session::open(session).replay()? {
                println!("{}", serde_json::to_string(&event)?);
            }
        }
    }
    Ok(())
}
