use std::io;
use structured_log_redactor::{process, Config, PatternRule};

fn main() {
    if let Err(error) = run() {
        eprintln!("structured-log-redactor: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut config = Config::default();
    let mut patterns_overridden = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-record-bytes" => {
                config.max_record_bytes = args.next().ok_or("missing byte limit")?.parse()?
            }
            "--max-nesting" => {
                config.max_nesting = args.next().ok_or("missing nesting limit")?.parse()?
            }
            "--mask" => config.mask = args.next().ok_or("missing mask")?,
            "--path" => config.paths.push(args.next().ok_or("missing path")?),
            "--pattern" => {
                if !patterns_overridden {
                    config.patterns.clear();
                    patterns_overridden = true;
                }
                let spec = args.next().ok_or("missing pattern NAME=NEEDLE")?;
                let (name, needle) = spec.split_once('=').ok_or("pattern must be NAME=NEEDLE")?;
                config.patterns.push(PatternRule {
                    name: name.into(),
                    needle: needle.into(),
                });
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let (counters, diagnostics) = process(io::stdin().lock(), io::stdout().lock(), &config)?;
    eprintln!(
        "{}",
        serde_json::json!({"counters": counters, "diagnostics": diagnostics})
    );
    Ok(())
}
