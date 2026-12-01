use llm_cache_key::{fingerprint, Rules};
use serde_json::Value;
use std::{collections::BTreeSet, env, fs, process};

fn read(path: &str) -> Result<Value, String> {
    let text = if path == "-" { use std::io::Read; let mut s = String::new(); std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?; s }
        else { fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))? };
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut excluded = BTreeSet::new();
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--exclude" { excluded.insert(args.next().ok_or("--exclude requires a JSON pointer")?); }
        else if arg == "--help" || arg == "-h" {
            println!("Usage: llm-cache-key [--exclude JSON_POINTER] REQUEST_A.json REQUEST_B.json\n       llm-cache-key [--exclude JSON_POINTER] REQUEST.json\nUse - for stdin. Compares canonical version 1 fingerprints."); return Ok(());
        } else { positional.push(arg); }
    }
    if positional.is_empty() || positional.len() > 2 { return Err("expected one or two request JSON files (see --help)".into()); }
    let rules = Rules { exclude: excluded, ..Rules::default() };
    let left = fingerprint(&read(&positional[0])?, &rules)?;
    let right = if positional.len() == 2 { Some(fingerprint(&read(&positional[1])?, &rules)?) } else { None };
    let equal = right.as_ref().is_some_and(|r| r.hex == left.hex);
    let mut report = serde_json::Map::new();
    report.insert("canonicalization_version".into(), Value::from(llm_cache_key::CANONICALIZATION_VERSION));
    report.insert("fingerprint_a".into(), Value::String(left.hex));
    report.insert("material_a".into(), left.material);
    report.insert("cacheability_a".into(), serde_json::json!({"cacheable":left.safety.cacheable,"reasons":left.safety.reasons}));
    if let Some(r) = right {
        report.insert("fingerprint_b".into(), Value::String(r.hex));
        report.insert("material_b".into(), r.material);
        report.insert("cacheability_b".into(), serde_json::json!({"cacheable":r.safety.cacheable,"reasons":r.safety.reasons}));
        report.insert("equal".into(), Value::Bool(equal));
        report.insert("normalized_equal".into(), Value::Bool(equal));
    }
    println!("{}", Value::Object(report));
    Ok(())
}

fn main() { if let Err(e) = run() { eprintln!("error: {e}"); process::exit(2); } }
