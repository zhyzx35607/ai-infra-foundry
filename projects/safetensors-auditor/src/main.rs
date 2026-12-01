use safetensors_auditor::{inspect, inspect_index, AuditError, Diagnostic, Limits, Report};
use serde::Serialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Serialize)]
struct FileResult {
    path: String,
    report: Option<Report>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
struct Summary {
    files: Vec<FileResult>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
struct JsonlRecord<'a> {
    path: &'a str,
    report: &'a Option<Report>,
    diagnostics: &'a [Diagnostic],
}

fn main() -> ExitCode {
    let mut limits = Limits::default();
    let mut json = false;
    let mut jsonl = false;
    let mut fail_on = "error".to_owned();
    let mut paths = Vec::new();
    let mut index_path = None;
    let mut metadata_keys = None::<Vec<String>>;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--jsonl" => jsonl = true,
            "--checksum" => limits.checksums = true,
            "--max-file-bytes" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_file_bytes = v,
                None => return usage(),
            },
            "--index" => match args.next() {
                Some(v) => index_path = Some(v),
                None => return usage(),
            },
            "--metadata-keys" => match args.next() {
                Some(value) => {
                    metadata_keys = Some(
                        value
                            .split(',')
                            .filter(|key| !key.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    )
                }
                None => return usage(),
            },
            "--max-header-bytes" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_header_bytes = v,
                None => return usage(),
            },
            "--max-tensors" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_tensors = v,
                None => return usage(),
            },
            "--max-dimensions" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_dimensions = v,
                None => return usage(),
            },
            "--max-metadata-bytes" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_metadata_bytes = v,
                None => return usage(),
            },
            "--fail-on" => match args.next() {
                Some(v) if ["never", "duplicate", "error"].contains(&v.as_str()) => fail_on = v,
                _ => return usage(),
            },
            "-h" | "--help" => {
                println!("usage: safetensors-auditor [--json|--jsonl] [--metadata-keys KEY[,KEY...]] [--checksum] [--max-header-bytes N] [--max-tensors N] [--max-dimensions N] [--max-metadata-bytes N] [--fail-on never|duplicate|error] FILE_OR_DIRECTORY...");
                return ExitCode::SUCCESS;
            }
            _ if arg.starts_with('-') => return usage(),
            _ => paths.push(arg),
        }
    }
    if paths.is_empty() {
        return usage();
    }
    let expanded = match expand_paths(&paths) {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let mut summary = Summary {
        files: Vec::new(),
        diagnostics: Vec::new(),
    };
    if let Some(index) = index_path {
        match inspect_index(index, &expanded, &limits) {
            Ok(report) => summary.diagnostics.extend(report.diagnostics),
            Err(error) => summary.diagnostics.push(error.0),
        }
    }
    for path in &expanded {
        match fs::File::open(path)
            .map_err(AuditError::from)
            .and_then(|file| inspect(file, &limits))
        {
            Ok(mut report) => {
                if let (Some(keys), Some(metadata)) =
                    (&metadata_keys, report.metadata.as_object_mut())
                {
                    metadata.retain(|key, _| keys.iter().any(|selected| selected == key));
                }
                let diagnostics = report
                    .diagnostics
                    .iter()
                    .map(|d| Diagnostic {
                        code: d.code,
                        message: d.message.clone(),
                        offset: d.offset,
                        range: d.range,
                    })
                    .collect();
                summary.files.push(FileResult {
                    path: path.display().to_string(),
                    report: Some(report),
                    diagnostics,
                });
            }
            Err(error) => summary.files.push(FileResult {
                path: path.display().to_string(),
                report: None,
                diagnostics: vec![error.0],
            }),
        }
    }
    let has_integrity_failures = summary
        .files
        .iter()
        .any(|file| !file.diagnostics.is_empty())
        || !summary.diagnostics.is_empty();
    if jsonl {
        for file in &summary.files {
            println!(
                "{}",
                serde_json::to_string(&JsonlRecord {
                    path: &file.path,
                    report: &file.report,
                    diagnostics: &file.diagnostics
                })
                .unwrap()
            );
        }
        if !summary.diagnostics.is_empty() {
            println!(
                "{}",
                serde_json::json!({"type":"summary","diagnostics":summary.diagnostics})
            );
        }
    } else if json {
        println!("{}", serde_json::to_string_pretty(&summary).unwrap());
    } else {
        print_summary(&summary);
    }
    let should_fail = match fail_on.as_str() {
        "never" => false,
        "duplicate" => !summary.diagnostics.is_empty(),
        _ => has_integrity_failures,
    };
    if should_fail {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn expand_paths(paths: &[String]) -> std::io::Result<Vec<PathBuf>> {
    fn visit(path: &Path, output: &mut Vec<PathBuf>) -> std::io::Result<()> {
        if path.is_dir() {
            let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
            entries.sort_by_key(|entry| entry.path());
            for entry in entries {
                visit(&entry.path(), output)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "safetensors") {
            output.push(path.to_path_buf());
        }
        Ok(())
    }
    let mut output = Vec::new();
    for path in paths {
        visit(Path::new(path), &mut output)?;
    }
    output.sort();
    output.dedup();
    Ok(output)
}

fn print_summary(summary: &Summary) {
    for file in &summary.files {
        if let Some(report) = &file.report {
            println!(
                "{}: {} tensors, {} bytes (header {})",
                file.path,
                report.tensors.len(),
                report.file_size,
                report.header_bytes
            );
            for tensor in &report.tensors {
                println!(
                    "  {} {} {:?} bytes={} range={}..{}",
                    tensor.name,
                    tensor.dtype,
                    tensor.shape,
                    tensor.byte_length,
                    tensor.start,
                    tensor.end
                );
            }
        }
        for diagnostic in &file.diagnostics {
            println!("{}: {}", diagnostic.code, diagnostic.message);
        }
    }
    for diagnostic in &summary.diagnostics {
        println!("{}: {}", diagnostic.code, diagnostic.message);
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: safetensors-auditor [--json|--jsonl] [--metadata-keys KEY[,KEY...]] [--checksum] [--max-header-bytes N] [--max-tensors N] [--max-dimensions N] [--max-metadata-bytes N] [--fail-on never|duplicate|error] FILE_OR_DIRECTORY...");
    ExitCode::from(2)
}
