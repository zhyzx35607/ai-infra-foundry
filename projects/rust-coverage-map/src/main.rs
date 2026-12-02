use rust_coverage_map::{map_export, parse_export, DEFAULT_MAX_INPUT};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::Path;

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 || args.len() > 4 {
        return Err(format!("usage: {} <coverage-export.json> <source-root> [max-input-bytes]", args.first().map(String::as_str).unwrap_or("rust-coverage-map")));
    }
    let limit = if args.len() == 4 { args[3].parse::<usize>().map_err(|_| "max-input-bytes must be an integer".to_string())? } else { DEFAULT_MAX_INPUT };
    let coverage_file = fs::File::open(&args[1]).map_err(|error| format!("cannot open coverage export: {error}"))?;
    let export = parse_export(coverage_file, limit).map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
    let root = Path::new(&args[2]);
    let mut sources = BTreeMap::new();
    collect_sources(root, root, &mut sources)?;
    let report = map_export(&export, &sources);
    report.write_json(io::stdout().lock()).map_err(|error| format!("cannot write report: {error}"))
}

fn collect_sources(root: &Path, directory: &Path, sources: &mut BTreeMap<String, String>) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| format!("cannot read source directory {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let metadata = entry.file_type().map_err(|error| error.to_string())?;
        if metadata.is_dir() {
            collect_sources(root, &path, sources)?;
        } else if metadata.is_file() && path.extension().is_some_and(|extension| extension == "rs") {
            let relative = path.strip_prefix(root).map_err(|error| error.to_string())?.to_string_lossy().replace('\\', "/");
            let key = rust_coverage_map::normalize_path(&relative);
            let contents = fs::read_to_string(&path).map_err(|error| format!("cannot read source {}: {error}", path.display()))?;
            sources.insert(key, contents);
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("rust-coverage-map: {error}");
        std::process::exit(2);
    }
}
