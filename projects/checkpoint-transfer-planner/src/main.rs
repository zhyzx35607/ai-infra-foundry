use checkpoint_transfer_planner::{build_manifest, plan, verify, Limits, Manifest};
use std::env;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> &'static str {
    "usage:\n  checkpoint-transfer-planner manifest --root DIR [--chunk-size BYTES] [--max-files N] [--max-manifest-bytes N] [--output FILE]\n  checkpoint-transfer-planner plan --source MANIFEST --destination MANIFEST\n  checkpoint-transfer-planner verify --manifest MANIFEST --root DIR"
}

fn option(args: &[String], key: &str) -> Result<Option<String>, String> {
    let mut value = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == key {
            if value.is_some() || i + 1 == args.len() {
                return Err(format!("{key} must occur once and have a value"));
            }
            value = Some(args[i + 1].clone());
            i += 1;
        }
        i += 1;
    }
    Ok(value)
}

fn required(args: &[String], key: &str) -> Result<String, String> {
    option(args, key)?.ok_or_else(|| format!("missing required option {key}"))
}

fn number<T: std::str::FromStr>(args: &[String], key: &str, default: T) -> Result<T, String> {
    option(args, key)?
        .map(|s| s.parse().map_err(|_| format!("invalid value for {key}")))
        .unwrap_or(Ok(default))
}

fn read_manifest(path: &str) -> Result<Manifest, String> {
    let file = File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    let mut bytes = Vec::new();
    BufReader::new(file)
        .take(Limits::default().max_manifest_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {path}: {e}"))?;
    if bytes.len() as u64 > Limits::default().max_manifest_bytes {
        return Err(format!("manifest {path} exceeds size limit"));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("invalid manifest {path}: {e}"))
}

fn emit_analysis(
    kind: &str,
    analysis: &checkpoint_transfer_planner::Analysis,
) -> Result<(), String> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for file in &analysis.files {
        let record = serde_json::json!({"type":"path","operation":kind,"path":file.path,"status":file.status,"chunks":file.chunks});
        serde_json::to_writer(&mut out, &record).map_err(|e| e.to_string())?;
        writeln!(out).map_err(|e| e.to_string())?;
    }
    let record = serde_json::json!({"type":"summary","operation":kind,"summary":analysis.summary});
    serde_json::to_writer(&mut out, &record).map_err(|e| e.to_string())?;
    writeln!(out).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

fn run() -> Result<u8, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage().into());
    };
    let opts = &args[1..];
    match command {
        "manifest" => {
            let root = PathBuf::from(required(opts, "--root")?);
            let chunk_size = number(opts, "--chunk-size", 4 * 1024 * 1024_u64)?;
            let limits = Limits {
                max_files: number(opts, "--max-files", 1_000_000_usize)?,
                max_manifest_bytes: number(
                    opts,
                    "--max-manifest-bytes",
                    Limits::default().max_manifest_bytes,
                )?,
            };
            let manifest = build_manifest(&root, chunk_size, limits)?;
            let output = option(opts, "--output")?;
            let mut writer: Box<dyn Write> = match output {
                Some(path) => {
                    Box::new(File::create(&path).map_err(|e| format!("cannot create {path}: {e}"))?)
                }
                None => Box::new(io::stdout().lock()),
            };
            serde_json::to_writer(&mut writer, &manifest).map_err(|e| e.to_string())?;
            writeln!(writer).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            Ok(0)
        }
        "plan" => {
            let source = read_manifest(&required(opts, "--source")?)?;
            let destination = read_manifest(&required(opts, "--destination")?)?;
            let result = plan(&source, &destination)?;
            let has_issues = result.summary.corrupt > 0;
            emit_analysis("plan", &result)?;
            Ok(if has_issues { 2 } else { 0 })
        }
        "verify" => {
            let manifest = read_manifest(&required(opts, "--manifest")?)?;
            let root = PathBuf::from(required(opts, "--root")?);
            let result = verify(&manifest, &root)?;
            let has_issues = result.summary.corrupt > 0 || result.summary.missing > 0;
            emit_analysis("verify", &result)?;
            Ok(if has_issues { 2 } else { 0 })
        }
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(0)
        }
        _ => Err(format!("unknown command {command}\n{}", usage())),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!(
                "{{\"type\":\"error\",\"message\":{}}}",
                serde_json::to_string(&error).unwrap_or_else(|_| "\"error\"".into())
            );
            ExitCode::from(1)
        }
    }
}
