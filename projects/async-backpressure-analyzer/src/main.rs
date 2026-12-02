use async_backpressure_analyzer::{analyze_source, Config, Finding};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

struct Args { paths: Vec<PathBuf>, json: bool, max_files: usize }

fn usage() -> &'static str { "Usage: async-backpressure [--json] [--max-files N] <path>...\nScans .rs files recursively. Suppress a finding with `// backpressure:ignore` on its line or the preceding line, optionally followed by a finding kind." }

fn parse_args() -> Result<Args, String> {
    let mut paths = Vec::new(); let mut json = false; let mut max_files = 10_000usize;
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--max-files" => max_files = it.next().ok_or("--max-files needs a number")?.parse().map_err(|_| "invalid --max-files")?,
            "-h" | "--help" => { println!("{}", usage()); std::process::exit(0); }
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() { return Err(usage().into()); }
    if max_files == 0 { return Err("--max-files must be greater than zero".into()); }
    Ok(Args { paths, json, max_files })
}

fn collect(path: &Path, out: &mut Vec<PathBuf>, limit: usize) -> Result<(), String> {
    if out.len() >= limit { return Err(format!("file limit ({limit}) reached")); }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.file_type().is_symlink() { return Ok(()); }
    if meta.is_file() {
        if path.extension().is_some_and(|e| e == "rs") { out.push(path.to_path_buf()); }
    } else if meta.is_dir() {
        let mut entries = fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?.map(|e| e.map(|v| v.path())).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        entries.sort();
        for entry in entries {
            if entry.file_name().is_some_and(|n| n == ".git" || n == "target") { continue; }
            collect(&entry, out, limit)?;
        }
    }
    Ok(())
}

fn suppressed(f: &Finding, source: &str) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    let current = f.line.saturating_sub(1);
    [current, current.saturating_sub(1)].into_iter().filter_map(|i| lines.get(i)).any(|line| {
        let Some((_, rule)) = line.split_once("backpressure:ignore") else { return false; };
        let selector = rule.trim().trim_start_matches('[').trim_end_matches(']').trim();
        selector.is_empty() || selector == f.kind
    })
}

fn run(args: Args) -> Result<i32, String> {
    let mut files = Vec::new();
    for path in &args.paths { collect(path, &mut files, args.max_files)?; }
    files.sort(); files.dedup();
    let mut findings = Vec::new(); let mut errors = Vec::new();
    for path in files {
        let display = path.to_string_lossy().into_owned();
        match fs::read_to_string(&path) {
            Err(e) => errors.push(format!("{display}: {e}")),
            Ok(source) => match analyze_source(&display, &source, &Config::default()) {
                Ok(mut found) => { found.retain(|f| !suppressed(f, &source)); findings.extend(found); }
                Err(e) => errors.push(format!("{display}: parse error: {e}")),
            }
        }
    }
    findings.sort_by(|a,b| (&a.path,a.line,a.column,&a.kind).cmp(&(&b.path,b.line,b.column,&b.kind)));
    if args.json {
        println!("{}", serde_json::json!({"findings":findings,"errors":errors}));
    } else {
        for f in &findings { println!("{}:{}:{}: {} [{} {:.2}] {}", f.path,f.line,f.column,f.severity,f.confidence,f.kind,f.message); for e in &f.evidence { println!("  evidence: {e}"); } }
        for e in &errors { eprintln!("error: {e}"); }
        if findings.is_empty() && errors.is_empty() { println!("No backpressure findings."); }
    }
    Ok(if errors.is_empty() { 0 } else { 2 })
}

fn main() {
    let code = match parse_args().and_then(run) { Ok(code) => code, Err(e) => { eprintln!("{e}"); 2 } };
    std::process::exit(code);
}
