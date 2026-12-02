use clap::{Parser, Subcommand};
use git_pack_indexer::{inspect_index_path, inspect_pack_path, lookup_object_path, Limits};
use serde_json::json;
use std::{path::PathBuf, process::ExitCode};
#[derive(Parser)]
#[command(
    name = "git-pack-indexer",
    version,
    about = "Bounded offline Git pack and index auditor"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[arg(long,global=true,default_value_t=Limits::default().input_bytes)]
    input_bytes: usize,
    #[arg(long,global=true,default_value_t=Limits::default().objects)]
    objects: usize,
    #[arg(long,global=true,default_value_t=Limits::default().object_bytes)]
    object_bytes: usize,
    #[arg(long,global=true,default_value_t=Limits::default().delta_depth)]
    delta_depth: usize,
    #[arg(long, global = true)]
    json: bool,
}
#[derive(Subcommand)]
enum Command {
    #[command(alias = "inspect-pack")]
    InspectPack {
        path: PathBuf,
    },
    #[command(alias = "inspect-index")]
    InspectIndex {
        path: PathBuf,
        #[arg(long)]
        pack: Option<PathBuf>,
    },
    Lookup {
        pack: PathBuf,
        id: String,
    },
}
fn main() -> ExitCode {
    let c = Cli::parse();
    let l = Limits {
        input_bytes: c.input_bytes,
        objects: c.objects,
        object_bytes: c.object_bytes,
        delta_depth: c.delta_depth,
    };
    let result: Result<serde_json::Value, git_pack_indexer::InspectError> = match c.command {
        Command::InspectPack { path } => {
            inspect_pack_path(&path, &l).map(|s| json!({"kind":"pack","path":path,"summary":s}))
        }
        Command::InspectIndex { path, pack } => inspect_index_path(&path, &l).and_then(|s| {
            let linked = if let Some(p) = pack {
                let ps = inspect_pack_path(&p, &l)?;
                if ps.pack_checksum != s.pack_checksum {
                    return Err(git_pack_indexer::InspectError::Invalid {
                        offset: 0,
                        message: "index pack checksum mismatch".into(),
                    });
                }
                Some(json!({"path":p,"summary":ps}))
            } else {
                None
            };
            Ok(json!({"kind":"index","path":path,"summary":s,"pack":linked}))
        }),
        Command::Lookup { pack, id } => {
            lookup_object_path(&pack,&id,&l).map(|o|json!({"kind":"object","id":id,"found":o.is_some(),"data":o.map(|x|String::from_utf8_lossy(&x).into_owned())}))
        }
    };
    match result {
        Ok(v) => {
            if c.json {
                println!("{}", serde_json::to_string(&v).unwrap())
            } else {
                println!("{}", serde_json::to_string_pretty(&v).unwrap())
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            let v = json!({"error":{"type":"corruption_or_io","message":e.to_string()}});
            if c.json {
                eprintln!("{}", serde_json::to_string(&v).unwrap())
            } else {
                eprintln!("{}", serde_json::to_string_pretty(&v).unwrap())
            }
            ExitCode::FAILURE
        }
    }
}
