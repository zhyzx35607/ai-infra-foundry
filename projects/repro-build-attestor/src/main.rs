use clap::{Parser, Subcommand};
use repro_build_attestor::{attest, canonical_json, compare, scan, validate_manifest, Manifest};
use std::{collections::BTreeMap, fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name="repro-build-attestor", about="Inventory build inputs and compare reproducibility manifests")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)]
enum Command {
    Scan { root: PathBuf, #[arg(long)] toolchain: Vec<String>, #[arg(long)] env: Vec<String> },
    Attest { manifest: PathBuf, output_root: PathBuf },
    Compare { expected: PathBuf, actual: PathBuf },
}
fn pairs(values: Vec<String>) -> Result<BTreeMap<String,String>,String> { let mut out=BTreeMap::new(); for v in values { let (k,val)=v.split_once('=').ok_or_else(||format!("expected KEY=VALUE, got {v:?}"))?; if out.insert(k.into(),val.into()).is_some(){return Err(format!("duplicate key {k}"));} } Ok(out) }
fn read_manifest(path: &PathBuf) -> Result<Manifest,String> { let data=fs::read(path).map_err(|e|format!("{}: {e}",path.display()))?; let m:Manifest=serde_json::from_slice(&data).map_err(|e|format!("{}: {e}",path.display()))?; validate_manifest(&m).map_err(|e|e.to_string())?; Ok(m) }
fn run() -> Result<(),String> {
    let cli=Cli::parse(); let json = match cli.command {
        Command::Scan{root,toolchain,env}=>{ let result=scan(&root,pairs(toolchain)?,pairs(env)?).map_err(|e|e.to_string())?; if !result.diagnostics.is_empty() { eprintln!("diagnostics: {}",serde_json::to_string(&result.diagnostics).map_err(|e|e.to_string())?); } canonical_json(&result.manifest).map_err(|e|e.to_string())? },
        Command::Attest{manifest,output_root}=>canonical_json(&attest(read_manifest(&manifest)?,&output_root).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?,
        Command::Compare{expected,actual}=>canonical_json(&compare(&read_manifest(&expected)?,&read_manifest(&actual)?).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?,
    };
    println!("{json}"); Ok(())
}
fn main() -> ExitCode { match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("error: {e}");ExitCode::FAILURE}} }
