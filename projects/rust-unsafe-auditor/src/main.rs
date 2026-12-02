use rust_unsafe_auditor::{analyze_path, json, text, Config};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut format = "text".to_owned();
    let mut path = None;
    let mut config = Config::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" => format = args.next().unwrap_or_default(),
            "--no-undocumented" => config.undocumented = false,
            "--no-public-unsafe" => config.public_unsafe = false,
            "--no-exposed-blocks" => config.exposed_blocks = false,
            "--help" | "-h" => { println!("Usage: rust-unsafe-auditor [--format text|json] [--no-undocumented] [--no-public-unsafe] [--no-exposed-blocks] <path>"); return; }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => { eprintln!("unexpected argument: {arg}"); std::process::exit(2); }
        }
    }
    let Some(path) = path else { eprintln!("missing source path"); std::process::exit(2); };
    if format != "text" && format != "json" { eprintln!("format must be text or json"); std::process::exit(2); }
    let report = analyze_path(&path, &config);
    if format == "json" { match json(&report) { Ok(output) => print!("{output}"), Err(error) => match error {} } }
    else { print!("{}", text(&report)); }
    if !report.complete { std::process::exit(1); }
}
