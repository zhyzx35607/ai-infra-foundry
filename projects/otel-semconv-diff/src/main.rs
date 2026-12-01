use clap::Parser;
use otel_semconv_diff::{compare, parse, Rules, Severity};
use std::{fs, path::PathBuf, process::ExitCode};
#[derive(Parser)]
#[command(about = "Compare versioned OpenTelemetry semantic-convention catalogs")]
struct Args {
    old: PathBuf,
    new: PathBuf,
    #[arg(long, value_enum, default_value = "json")]
    format: Format,
    #[arg(long, default_value = "info")]
    added: String,
    #[arg(long, default_value = "breaking")]
    removed: String,
    #[arg(long, default_value = "warning")]
    renamed: String,
    #[arg(long, default_value = "breaking")]
    type_changed: String,
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum Format {
    Json,
    Text,
}
fn severity(s: &str) -> Result<Severity, String> {
    match s {
        "info" => Ok(Severity::Info),
        "warning" => Ok(Severity::Warning),
        "breaking" => Ok(Severity::Breaking),
        _ => Err(format!(
            "invalid severity {s}, expected info, warning, or breaking"
        )),
    }
}
fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let args = Args::parse();
    let old = parse(&fs::read_to_string(args.old)?)?;
    let new = parse(&fs::read_to_string(args.new)?)?;
    let rules = Rules {
        added: severity(&args.added)?,
        removed: severity(&args.removed)?,
        renamed: severity(&args.renamed)?,
        type_changed: severity(&args.type_changed)?,
        ..Rules::default()
    };
    let report = compare(&old, &new, &rules)?;
    match args.format {
        Format::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        Format::Text => {
            println!(
                "{} -> {}: {}",
                report.old_release,
                report.new_release,
                if report.compatible {
                    "compatible"
                } else {
                    "breaking"
                }
            );
            for c in &report.changes {
                println!(
                    "{:8} {:8} {} {}",
                    format!("{:?}", c.severity).to_ascii_lowercase(),
                    c.classification,
                    c.id,
                    c.migration.as_deref().unwrap_or("")
                );
            }
            if report.changes.is_empty() {
                println!("no convention changes");
            }
        }
    }
    Ok(report.compatible)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("otel-semconv-diff: {e}");
            ExitCode::from(2)
        }
    }
}
