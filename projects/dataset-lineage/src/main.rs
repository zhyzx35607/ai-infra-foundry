use clap::{Parser, Subcommand, ValueEnum};
use dataset_lineage::{
    diff, read_manifest, snapshot, verify, write_manifest, Manifest, SymlinkMode,
};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(about = "Create, compare, and verify content-addressed dataset snapshots")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Snapshot {
        directory: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long = "ignore")]
        ignores: Vec<String>,
        #[arg(long, value_enum, default_value = "skip")]
        symlinks: LinkArg,
    },
    Diff {
        before: PathBuf,
        after: PathBuf,
    },
    Verify {
        directory: PathBuf,
        manifest: PathBuf,
        #[arg(long = "ignore")]
        ignores: Vec<String>,
        #[arg(long, value_enum, default_value = "skip")]
        symlinks: LinkArg,
    },
    Bench {
        #[arg(long, default_value_t = 5000)]
        files: usize,
        #[arg(long, default_value_t = 1024)]
        bytes: usize,
    },
}
#[derive(Clone, Copy, ValueEnum)]
enum LinkArg {
    Skip,
    Record,
    Follow,
}
impl From<LinkArg> for SymlinkMode {
    fn from(v: LinkArg) -> Self {
        match v {
            LinkArg::Skip => Self::Skip,
            LinkArg::Record => Self::Record,
            LinkArg::Follow => Self::Follow,
        }
    }
}
fn emit(value: &impl Serialize) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Snapshot {
            directory,
            output,
            ignores,
            symlinks,
        } => {
            let m = snapshot(&directory, &ignores, symlinks.into())?;
            write_manifest(&output, &m)?;
            emit(&m)?;
        }
        Command::Diff { before, after } => {
            let a = read_manifest(&before)?;
            let b = read_manifest(&after)?;
            #[derive(Serialize)]
            struct Report<'a> {
                before_root: &'a str,
                after_root: &'a str,
                changes: Vec<dataset_lineage::Change>,
            }
            emit(&Report {
                before_root: &a.root,
                after_root: &b.root,
                changes: diff(&a, &b),
            })?;
        }
        Command::Verify {
            directory,
            manifest,
            ignores,
            symlinks,
        } => {
            let m = read_manifest(&manifest)?;
            let result = verify(&directory, &m, &ignores, symlinks.into())?;
            emit(&result)?;
            if !result.valid {
                std::process::exit(2);
            }
        }
        Command::Bench { files, bytes } => bench(files, bytes)?,
    }
    Ok(())
}
fn bench(files: usize, bytes: usize) -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::temp_dir().join(format!("dataset-lineage-bench-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base)?;
    }
    std::fs::create_dir_all(&base)?;
    let payload = vec![b'x'; bytes];
    for i in 0..files {
        std::fs::write(base.join(format!("file-{i:08}.bin")), &payload)?;
    }
    let started = Instant::now();
    let manifest: Manifest = snapshot(&base, &[], SymlinkMode::Skip)?;
    let elapsed = started.elapsed();
    let report = serde_json::json!({"files":files,"bytes_per_file":bytes,"total_bytes":files.saturating_mul(bytes),"elapsed_ms":elapsed.as_millis(),"files_per_second":if elapsed.as_secs_f64()>0.0 {files as f64/elapsed.as_secs_f64()} else {0.0},"mib_per_second":if elapsed.as_secs_f64()>0.0 {(files.saturating_mul(bytes)) as f64/1048576.0/elapsed.as_secs_f64()} else {0.0},"estimated_manifest_memory_bytes":serde_json::to_vec(&manifest)?.len(),"peak_rss_bytes":peak_rss_bytes(),"root":manifest.root});
    emit(&report)?;
    std::fs::remove_dir_all(base)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn peak_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib = status.lines().find_map(|line| {
        line.strip_prefix("VmHWM:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    })?;
    Some(kib.saturating_mul(1024))
}

#[cfg(not(target_os = "linux"))]
fn peak_rss_bytes() -> Option<u64> {
    None
}
