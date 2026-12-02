use clap::Parser;
use std::{fs::File, io::Read, path::PathBuf, process::ExitCode};
use artifact_shard_integrity::{Manifest,verify,MAX_MANIFEST_BYTES};
#[derive(Parser)]
#[command(about="Stream-verify versioned artifact shard manifests")]
struct Args { #[arg(long)] manifest:PathBuf, #[arg(long)] root:PathBuf }
fn run()->Result<bool,Box<dyn std::error::Error>>{let a=Args::parse();let f=File::open(a.manifest)?;let mut bytes=Vec::new();f.take(MAX_MANIFEST_BYTES+1).read_to_end(&mut bytes)?;let m=Manifest::parse(&bytes)?;let r=verify(&m,&a.root);println!("{}",serde_json::to_string_pretty(&r)?);Ok(r.complete)}
fn main()->ExitCode{match run(){Ok(true)=>ExitCode::SUCCESS,Ok(false)=>ExitCode::from(1),Err(e)=>{eprintln!("{e}");ExitCode::from(2)}}}
