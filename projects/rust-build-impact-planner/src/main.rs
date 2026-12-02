use rust_build_impact_planner::{ChangeSet, Graph};
use std::{env, fs, path::Path};
fn main() { if let Err(e)=run() { eprintln!("error: {e}"); std::process::exit(2); } }
fn run()->Result<(),String> {
    let args:Vec<String>=env::args().collect(); if args.len()<3 { return Err("usage: rust-build-impact-planner <metadata.json> <changes.json> [--max-bytes N]".into()); }
    let mut max=8*1024*1024; if args.len()>3 { if args.get(3).map(String::as_str)!=Some("--max-bytes") {return Err("expected --max-bytes N".into());} max=args.get(4).ok_or("missing byte limit")?.parse().map_err(|_|"invalid byte limit")?; }
    let graph=Graph::load(Path::new(&args[1]),max)?; let changes:ChangeSet=serde_json::from_str(&fs::read_to_string(&args[2]).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    println!("{}",serde_json::to_string_pretty(&graph.plan(&changes)).map_err(|e|e.to_string())?); Ok(())
}
