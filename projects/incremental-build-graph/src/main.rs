use incremental_build_graph::{BuildGraph, Cache, Manifest};
use std::{env, fs, process};

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else { eprintln!("usage: incremental-build-graph <manifest.json> [cache.json]"); process::exit(2); };
    let cache_path = args.next();
    if args.next().is_some() { eprintln!("too many arguments"); process::exit(2); }
    let result = run(&path, cache_path.as_deref());
    if let Err(error) = result { eprintln!("{error}"); process::exit(1); }
}

fn run(path: &str, cache_path: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = fs::read(path)?;
    if bytes.len() > 16 * 1024 * 1024 { return Err("manifest exceeds 16 MiB limit".into()); }
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let graph = BuildGraph::from_manifest(manifest)?;
    let cache = if let Some(cache_path) = cache_path {
        let cache_bytes = fs::read(cache_path)?;
        if cache_bytes.len() > 16 * 1024 * 1024 { return Err("cache exceeds 16 MiB limit".into()); }
        serde_json::from_slice::<Cache>(&cache_bytes)?
    } else { Cache::default() };
    println!("{}", serde_json::to_string_pretty(&graph.plan(&cache))?);
    Ok(())
}
