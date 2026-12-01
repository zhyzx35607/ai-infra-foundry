use safetensors_shard_assembler::{plan, Limits};
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!("usage: safetensors-shard-assembler INDEX.json [--max-manifest-bytes N] [--max-files N] [--max-tensors N] [--max-header-bytes N] [--max-shard-bytes N]");
    std::process::exit(2)
}
fn main() {
    let mut args = std::env::args().skip(1);
    let Some(index) = args.next() else { usage() };
    let mut limits = Limits::default();
    while let Some(flag) = args.next() {
        let Some(raw) = args.next() else { usage() };
        let Ok(n) = raw.parse::<u64>() else { usage() };
        match flag.as_str() {
            "--max-manifest-bytes" => limits.max_manifest_bytes = n,
            "--max-files" => limits.max_files = usize::try_from(n).unwrap_or(usize::MAX),
            "--max-tensors" => limits.max_tensors = usize::try_from(n).unwrap_or(usize::MAX),
            "--max-header-bytes" => limits.max_header_bytes = n,
            "--max-shard-bytes" => limits.max_shard_bytes = n,
            _ => usage(),
        }
    }
    let report = plan(&PathBuf::from(index), &limits);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serializes")
    );
    if !report.valid {
        std::process::exit(1);
    }
}
