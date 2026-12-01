use clap::Parser;
use schema_evolution_engine::{compare, stable_json, VersionedSchema};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "schema-evolution", about = "Compare versioned record schemas and plan migrations")]
struct Args { old: PathBuf, new: PathBuf }

fn main() {
    let args = Args::parse();
    let result = (|| {
        let old = VersionedSchema::parse_file(&args.old).map_err(|e| e.to_string())?;
        let new = VersionedSchema::parse_file(&args.new).map_err(|e| e.to_string())?;
        stable_json(&compare(&old, &new)).map_err(|e| e.to_string())
    })();
    match result {
        Ok(json) => { println!("{json}"); }
        Err(error) => { eprintln!("schema-evolution: {error}"); std::process::exit(2); }
    }
}
