use model_shard_inspector::{compare, inspect, parse_bounded, MAX_INPUT_BYTES};
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process,
};

fn read(path: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| format!("{path}: {e}"))?)
    };
    input
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("metadata exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    Ok(bytes)
}

fn manifest(path: &str) -> Result<model_shard_inspector::Manifest, String> {
    parse_bounded(&read(path)?)
}

fn inspect_path(path: &str) -> Result<model_shard_inspector::Inspection, String> {
    let manifest = manifest(path)?;
    let mut report = inspect(&manifest);
    let base = if path == "-" {
        env::current_dir().map_err(|e| e.to_string())?
    } else {
        Path::new(path)
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    };
    for shard in &manifest.shards {
        let shard_path: PathBuf = base.join(&shard.name);
        match std::fs::metadata(&shard_path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => report.diagnostics.push(model_shard_inspector::Diagnostic {
                code: "shard_not_file".into(),
                tensor: None,
                shard: Some(shard.name.clone()),
                message: "shard path exists but is not a regular file".into(),
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                report.diagnostics.push(model_shard_inspector::Diagnostic {
                    code: "missing_shard_file".into(),
                    tensor: None,
                    shard: Some(shard.name.clone()),
                    message: "referenced shard file does not exist".into(),
                })
            }
            Err(error) => report.diagnostics.push(model_shard_inspector::Diagnostic {
                code: "shard_file_unavailable".into(),
                tensor: None,
                shard: Some(shard.name.clone()),
                message: format!("cannot inspect shard file metadata: {error}"),
            }),
        }
    }
    report.diagnostics.sort_by(|a, b| {
        a.tensor
            .cmp(&b.tensor)
            .then(a.shard.cmp(&b.shard))
            .then(a.code.cmp(&b.code))
            .then(a.message.cmp(&b.message))
    });
    report.valid = report.diagnostics.is_empty();
    Ok(report)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let output = match args.as_slice() {
        [command, input] if command == "inspect" => {
            serde_json::to_value(inspect_path(input)?).map_err(|e| e.to_string())?
        }
        [command, before, after] if command == "compare" => {
            serde_json::to_value(compare(&manifest(before)?, &manifest(after)?))
                .map_err(|e| e.to_string())?
        }
        _ => {
            return Err(
                "usage: model-shard-inspector inspect <manifest|-> | compare <before> <after>"
                    .into(),
            )
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(1);
    }
}
