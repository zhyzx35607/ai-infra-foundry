use std::{env, fs::File, io::Read, process};

fn usage() -> ! {
    eprintln!("usage: elf-relocation-auditor <file> [--max-file-size BYTES] [--max-sections COUNT] [--max-records COUNT] [--pretty]");
    process::exit(2)
}

fn number(value: Option<String>) -> usize {
    value
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| usage())
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else { usage() };
    let mut max_file_size = 64 * 1024 * 1024usize;
    let mut max_records = 2_000_000usize;
    let mut max_sections = 65_536usize;
    let mut pretty = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pretty" => pretty = true,
            "--max-file-size" => max_file_size = number(args.next()),
            "--max-records" => max_records = number(args.next()),
            "--max-sections" => max_sections = number(args.next()),
            _ => usage(),
        }
    }
    let file = File::open(&path).unwrap_or_else(|e| {
        eprintln!("cannot read input: {e}");
        process::exit(2)
    });
    let read_limit = u64::try_from(max_file_size)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut limited = file.take(read_limit);
    let mut bytes = Vec::new();
    if let Err(e) = limited.read_to_end(&mut bytes) {
        eprintln!("cannot read input: {e}");
        process::exit(2);
    }
    if bytes.len() > max_file_size {
        eprintln!("input exceeds --max-file-size");
        process::exit(2);
    }
    let report =
        elf_relocation_auditor::inspect_with_limits_and_sections(&bytes, max_records, max_sections);
    let json = if pretty {
        serde_json::to_string_pretty(&report)
    } else {
        serde_json::to_string(&report)
    }
    .expect("report serialization");
    println!("{json}");
    if !report.diagnostics.is_empty() {
        process::exit(1);
    }
}
