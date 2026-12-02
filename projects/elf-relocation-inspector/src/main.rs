use std::{env, fs::File, io::Read, process};

fn usage() -> ! {
    eprintln!("usage: elf-relocation-inspector <file> [--format json|text] [--pretty] [--max-file-size BYTES] [--max-records COUNT]");
    process::exit(2)
}

fn number(value: Option<String>) -> usize {
    value
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| usage())
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else { usage() };
    let mut max_size = 64 * 1024 * 1024usize;
    let mut max_records = 2_000_000usize;
    let mut pretty = false;
    let mut format = String::from("json");
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pretty" => pretty = true,
            "--max-file-size" => max_size = number(args.next()),
            "--max-records" => max_records = number(args.next()),
            "--format" => {
                format = args.next().unwrap_or_else(|| usage());
                if !matches!(format.as_str(), "json" | "text") {
                    usage();
                }
            }
            _ => usage(),
        }
    }
    let file = File::open(&path).unwrap_or_else(|error| {
        eprintln!("cannot read input: {error}");
        process::exit(2)
    });
    let read_limit = (max_size as u64).saturating_add(1);
    let mut bytes = Vec::new();
    if let Err(error) = file.take(read_limit).read_to_end(&mut bytes) {
        eprintln!("cannot read input: {error}");
        process::exit(2);
    }
    if bytes.len() > max_size {
        eprintln!("input exceeds --max-file-size");
        process::exit(2);
    }
    match elf_relocation_inspector::inspect_with_limits(&bytes, max_records) {
        Err(error) => {
            if format == "json" {
                println!("{}", serde_json::to_string(&error).unwrap());
            } else {
                let offset = error
                    .offset
                    .map(|value| format!("0x{value:x}"))
                    .unwrap_or_else(|| "-".into());
                println!("ERROR {} offset={} {}", error.code, offset, error.message);
            }
            process::exit(1);
        }
        Ok(report) => {
            if format == "json" {
                let output = if pretty {
                    serde_json::to_string_pretty(&report)
                } else {
                    serde_json::to_string(&report)
                }
                .unwrap();
                println!("{output}");
            } else {
                println!(
                    "{} {} {} sections={} symbols={} relocations={}",
                    report.class,
                    report.endian,
                    report.machine,
                    report.sections.len(),
                    report.symbols.len(),
                    report.relocations.len()
                );
                for diagnostic in &report.diagnostics {
                    let section = diagnostic
                        .section
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".into());
                    let offset = diagnostic
                        .offset
                        .map(|value| format!("0x{value:x}"))
                        .unwrap_or_else(|| "-".into());
                    println!(
                        "{} {} section={} offset={} {}",
                        diagnostic.severity, diagnostic.code, section, offset, diagnostic.message
                    );
                }
                for relocation in &report.relocations {
                    println!("relocation section={} target={} offset=0x{:x} type={} symbol={} resolved={}", relocation.section, relocation.target_section, relocation.offset, relocation.kind, relocation.symbol.as_deref().unwrap_or("<missing>"), relocation.resolved);
                }
            }
            if !report.diagnostics.is_empty() {
                process::exit(1);
            }
        }
    }
}
