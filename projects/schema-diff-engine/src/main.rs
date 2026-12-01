use clap::{Parser, ValueEnum};
use schema_diff_engine::{compare_files, stable_json, Report};
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "schema-diff",
    about = "Compare JSON Schema versions directionally"
)]
struct Args {
    old: PathBuf,
    new: PathBuf,
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

fn main() {
    let args = Args::parse();
    match compare_files(&args.old, &args.new) {
        Ok(report) => {
            let rendered = match args.format {
                Format::Json => stable_json(&report),
                Format::Text => Ok(render_text(&report)),
            };
            match rendered {
                Ok(output) => println!("{output}"),
                Err(error) => {
                    eprintln!("serialization error: {error}");
                    std::process::exit(2);
                }
            }
            if !report.compatible_backward || !report.compatible_forward {
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("schema comparison failed: {error}");
            std::process::exit(2);
        }
    }
}

fn render_text(report: &Report) -> String {
    let mut output = format!(
        "Backward compatible: {}\nForward compatible: {}\n",
        report.compatible_backward, report.compatible_forward
    );
    if report.changes.is_empty() {
        output.push_str("No compatibility changes detected.\n");
    }
    for change in &report.changes {
        output.push_str(&format!(
            "{:?} {:?} {} [{}] {}\n",
            change.severity, change.direction, change.path, change.kind, change.explanation
        ));
    }
    for step in &report.migration {
        output.push_str(&format!(
            "Migration {} at {} safe={} lossy={} — {}\n",
            step.operation, step.path, step.safe, step.lossy, step.explanation
        ));
    }
    output
}

#[allow(dead_code)]
fn _write_fixture(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    fs::write(path, text)
}
