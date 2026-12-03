use checkpoint_shard_integrity::{verify, Manifest, VerificationOptions};
use std::{
    fs::File,
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    process,
};

#[derive(Debug)]
struct Options {
    manifest: PathBuf,
    shard_root: Option<PathBuf>,
    json: Option<PathBuf>,
    concurrency: usize,
    buffer_bytes: usize,
}

fn usage() -> &'static str {
    "Usage: checkpoint-shard-integrity --manifest PATH [OPTIONS]\n\
     Stream shard checksums and report tensor coverage findings.\n\
     Options:\n\
       --manifest PATH       Version-1 JSON manifest (required)\n\
       --shard-root DIR      Base directory for relative shard paths (default: manifest directory)\n\
       --concurrency N       Maximum concurrent shard readers (default: 4)\n\
       --buffer-bytes N      I/O buffer per reader (default: 65536)\n\
       --json PATH           Write the JSON report to PATH (default: stdout)\n\
       -h, --help            Show this help\n\
     Exit status is 1 when findings prevent a complete clean audit, and 2 for input errors."
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut manifest = None;
    let mut shard_root = None;
    let mut json = None;
    let mut concurrency = 4;
    let mut buffer_bytes = 64 * 1024;
    while let Some(option) = args.next() {
        if option == "-h" || option == "--help" {
            return Ok(None);
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}\n\n{}", usage()))?;
        match option.as_str() {
            "--manifest" => set_once(&mut manifest, PathBuf::from(value), &option)?,
            "--shard-root" => set_once(&mut shard_root, PathBuf::from(value), &option)?,
            "--json" => set_once(&mut json, PathBuf::from(value), &option)?,
            "--concurrency" => {
                concurrency = value.parse().map_err(|_| {
                    format!("invalid positive integer for --concurrency: {value:?}")
                })?;
            }
            "--buffer-bytes" => {
                buffer_bytes = value.parse().map_err(|_| {
                    format!("invalid positive integer for --buffer-bytes: {value:?}")
                })?;
            }
            _ => return Err(format!("unknown option: {option}\n\n{}", usage())),
        }
    }
    let manifest =
        manifest.ok_or_else(|| format!("missing required --manifest PATH\n\n{}", usage()))?;
    Ok(Some(Options {
        manifest,
        shard_root,
        json,
        concurrency,
        buffer_bytes,
    }))
}

fn set_once<T>(slot: &mut Option<T>, value: T, option: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("option specified more than once: {option}"));
    }
    Ok(())
}

fn run() -> Result<i32, String> {
    let options = match parse_args(std::env::args().skip(1))? {
        Some(options) => options,
        None => {
            println!("{}", usage());
            return Ok(0);
        }
    };
    let file = File::open(&options.manifest).map_err(|error| {
        format!(
            "could not open manifest {}: {error}",
            options.manifest.display()
        )
    })?;
    let manifest =
        Manifest::from_reader(BufReader::new(file)).map_err(|error| error.to_string())?;
    let default_root = options
        .manifest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let shard_root = options.shard_root.as_deref().unwrap_or(default_root);
    let report = verify(
        &manifest,
        shard_root,
        VerificationOptions {
            concurrency: options.concurrency,
            buffer_bytes: options.buffer_bytes,
        },
    )
    .map_err(|error| format!("invalid verification options: {error}"))?;

    eprintln!(
        "audit: content={} shards={}/{} verified, coverage_findings={} (metadata only), content_findings={}, io_findings={}, concurrent_shard_workers={}/{}, io_buffer<= {} bytes",
        report.summary.content_verification,
        report.summary.shards_verified,
        report.summary.shards_total,
        report.summary.coverage_findings,
        report.summary.content_findings,
        report.summary.io_findings,
        report.summary.peak_concurrent_shard_workers,
        report.summary.concurrency_limit,
        report.summary.maximum_io_buffer_bytes,
    );
    let has_findings = !report.coverage_findings.is_empty()
        || !report.verification_findings.is_empty()
        || report.summary.content_verification != "verified";
    let bytes = serde_json::to_vec_pretty(&report)
        .map_err(|error| format!("could not serialize verification report: {error}"))?;
    match options.json {
        Some(path) => std::fs::write(&path, bytes)
            .map_err(|error| format!("could not write report {}: {error}", path.display()))?,
        None => {
            let stdout = io::stdout();
            let mut output = stdout.lock();
            output
                .write_all(&bytes)
                .and_then(|()| output.write_all(b"\n"))
                .map_err(|error| format!("could not write JSON report: {error}"))?;
        }
    }
    Ok(if has_findings { 1 } else { 0 })
}

fn main() {
    match run() {
        Ok(status) => process::exit(status),
        Err(error) => {
            eprintln!("error: {error}");
            process::exit(2);
        }
    }
}
