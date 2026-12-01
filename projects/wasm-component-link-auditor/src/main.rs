use std::{collections::BTreeMap, fs, io::{self, Read}, path::PathBuf};
use wasm_component_link_auditor::{analyze, Limits};

fn main() {
    if let Err(e) = run() { eprintln!("wasm-component-link-auditor: {e}"); std::process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1); let mut files = Vec::new(); let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-bytes" => limits.max_bytes = args.next().ok_or("missing --max-bytes value")?.parse()?,
            "--max-sections" => limits.max_sections = args.next().ok_or("missing --max-sections value")?.parse()?,
            "--max-items" => limits.max_items = args.next().ok_or("missing --max-items value")?.parse()?,
            "--max-depth" => limits.max_depth = args.next().ok_or("missing --max-depth value")?.parse()?,
            "-h" | "--help" => { println!("Usage: wasm-component-link-auditor [--max-bytes N] [--max-sections N] [--max-items N] COMPONENT.wasm ..."); return Ok(()); }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}").into()),
            _ => files.push(PathBuf::from(arg)),
        }
    }
    let mut inputs = BTreeMap::new();
    if files.is_empty() {
        let mut bytes = Vec::new(); io::stdin().read_to_end(&mut bytes)?; inputs.insert("stdin".into(), bytes);
    } else {
        for path in files { let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("component").to_owned(); inputs.insert(name, fs::read(path)?); }
    }
    let (graph, errors) = analyze(&inputs, &limits);
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"graph": graph, "parse_errors": errors}))?);
    Ok(())
}
