use safetensors_auditor::{inspect, inspect_index, AuditError, Diagnostic, Limits, Report};
use serde::Serialize;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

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
            _ if arg.starts_with('-') && arg != "-" => return usage(),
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
        let stdin_path = if path == Path::new("-") {
            match spool_stdin(limits.max_file_bytes) {
                Ok(path) => Some(path),
                Err(error) => {
                    summary.files.push(FileResult {
                        path: "-".to_owned(),
                        report: None,
                        diagnostics: vec![error.0],
                    });
                    continue;
                }
            }
        } else {
            None
        };
        let input_path = stdin_path.as_deref().unwrap_or(path);
        let result = fs::File::open(input_path)
            .map_err(AuditError::from)
            .and_then(|file| inspect(file, &limits));
        if let Some(temp_path) = stdin_path {
            let _ = fs::remove_file(temp_path);
        }
        match result {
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
        if path == "-" {
            output.push(PathBuf::from("-"));
            continue;
        }
        visit(Path::new(path), &mut output)?;
    }
    output.sort();
    output.dedup();
    Ok(output)
}

fn spool_stdin(max_file_bytes: u64) -> Result<PathBuf, AuditError> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&directory).map_err(AuditError::from)?;
    let (path, mut file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            "stdin-{}-{sequence}.safetensors",
            std::process::id()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(AuditError::from(error)),
        }
    };
    let mut stdin = io::stdin().lock();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    let result = (|| {
        loop {
            let count = stdin.read(&mut buffer).map_err(AuditError::from)?;
            if count == 0 {
                break;
            }
            total = total.checked_add(count as u64).ok_or_else(|| {
                AuditError(safetensors_auditor::Diagnostic {
                    code: "file_limit",
                    message: "stdin length overflows u64".to_owned(),
                    offset: None,
                    range: None,
                })
            })?;
            if total > max_file_bytes {
                return Err(AuditError(safetensors_auditor::Diagnostic {
                    code: "file_limit",
                    message: format!("stdin exceeds file limit {max_file_bytes}"),
                    offset: None,
                    range: None,
                }));
            }
            file.write_all(&buffer[..count]).map_err(AuditError::from)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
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
