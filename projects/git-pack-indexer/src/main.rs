use clap::{Parser, Subcommand};
use git_pack_indexer::{inspect_index_path, inspect_pack_path, Limits};
use serde_json::json;
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "git-pack-indexer",
    version,
    about = "Bounded offline Git pack and index inspector"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Maximum bytes read from each input.
    #[arg(long, global = true, default_value_t = Limits::default().input_bytes)]
    input_bytes: usize,
    /// Maximum declared object count.
    #[arg(long, global = true, default_value_t = Limits::default().objects)]
    objects: usize,
    /// Maximum inflated object size.
    #[arg(long, global = true, default_value_t = Limits::default().object_bytes)]
    object_bytes: usize,
    /// Maximum permitted delta chain depth (reserved for delta resolution).
    #[arg(long, global = true, default_value_t = Limits::default().delta_depth)]
    delta_depth: usize,
    /// Emit compact deterministic JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Validate a pack header, entries, zlib streams, and trailer checksum.
    InspectPack { path: PathBuf },
    /// Validate an index v2 and optionally compare its pack checksum with a pack.
    InspectIndex {
        path: PathBuf,
        #[arg(long)]
        pack: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let limits = Limits {
        input_bytes: cli.input_bytes,
        objects: cli.objects,
        object_bytes: cli.object_bytes,
        delta_depth: cli.delta_depth,
    };
    let result = match cli.command {
        Command::InspectPack { path } => inspect_pack_path(&path, &limits)
            .map(|s| json!({"kind":"pack", "path":path, "summary":s})),
        Command::InspectIndex { path, pack } => {
            let index = inspect_index_path(&path, &limits);
            index.and_then(|summary| {
                let linked_pack = if let Some(pack_path) = pack {
                    let pack_summary = inspect_pack_path(&pack_path, &limits)?;
                    if pack_summary.pack_checksum != summary.pack_checksum {
                        return Err(git_pack_indexer::InspectError::Invalid {
                            offset: 0,
                            message: format!(
                                "index pack checksum {} does not match pack checksum {}",
                                summary.pack_checksum, pack_summary.pack_checksum
                            ),
                        });
                    }
                    let pack_offsets: std::collections::BTreeSet<u64> = pack_summary
                        .entries
                        .iter()
                        .map(|entry| entry.offset as u64)
                        .collect();
                    let index_offsets: std::collections::BTreeSet<u64> =
                        summary.entry_offsets.iter().copied().collect();
                    if summary.object_count != pack_summary.object_count as usize
                        || index_offsets != pack_offsets
                    {
                        return Err(git_pack_indexer::InspectError::Invalid {
                            offset: 0,
                            message:
                                "index references an offset that is not an object entry in the pack"
                                    .into(),
                        });
                    }
                    Some(json!({"path":pack_path,"summary":pack_summary}))
                } else {
                    None
                };
                Ok(json!({"kind":"index", "path":path, "summary":summary, "pack":linked_pack}))
            })
        }
    };
    match result {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string(&value).expect("JSON serialization cannot fail")
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            let value = json!({"error":{"type":"corruption_or_io", "message":error.to_string()}});
            eprintln!(
                "{}",
                serde_json::to_string(&value).expect("JSON serialization cannot fail")
            );
            ExitCode::FAILURE
        }
    }
}
