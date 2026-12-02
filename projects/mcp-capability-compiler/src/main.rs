use mcp_capability_compiler::{
    compile, parse_manifest, Diagnostic, Manifest, MAX_MANIFESTS, MAX_MANIFEST_BYTES,
};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("mcp-capability-compiler: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let paths: Vec<String> = args.collect();
    if command != "compile" || paths.is_empty() || paths.len() > MAX_MANIFESTS {
        return Err("usage: mcp-capability-compiler compile MANIFEST.json...".into());
    }
    let mut parsed: Vec<(String, Manifest)> = Vec::new();
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for path in paths {
        let metadata = fs::metadata(&path).map_err(|e| format!("cannot inspect {path}: {e}"))?;
        if metadata.len() > MAX_MANIFEST_BYTES as u64 {
            diagnostics.push(Diagnostic {
                code: "manifest_too_large".into(),
                manifest: Some(path),
                tool: None,
                message: format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
            });
            continue;
        }
        let contents = fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        match parse_manifest(&contents, &path) {
            Ok(manifest) => parsed.push((path, manifest)),
            Err(mut found) => diagnostics.append(&mut found),
        }
    }
    if !diagnostics.is_empty() {
        let value = serde_json::json!({"catalog": null, "diagnostics": diagnostics});
        serde_json::to_writer(io::stdout().lock(), &value).map_err(|e| e.to_string())?;
        println!();
        std::process::exit(1);
    }
    let result = compile(parsed);
    if let Some(catalog) = result.catalog {
        serde_json::to_writer(io::stdout().lock(), &catalog).map_err(|e| e.to_string())?;
        println!();
        Ok(())
    } else {
        let value = serde_json::json!({"catalog": null, "diagnostics": result.diagnostics});
        serde_json::to_writer(io::stdout().lock(), &value).map_err(|e| e.to_string())?;
        println!();
        std::process::exit(1);
    }
}

#[allow(dead_code)]
fn read_stdin_bounded() -> Result<String, String> {
    let mut input = String::new();
    io::stdin()
        .take(256 * 1024 + 1)
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > 256 * 1024 {
        return Err("stdin exceeds the manifest size limit".into());
    }
    Ok(input)
}
