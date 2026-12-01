use clap::{Parser, ValueEnum};
use grammar_diff::{compare_files, render_text, severity_exits, stable_json};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "grammar-diff",
    about = "Compare bounded JSON Schema output grammars"
)]
struct Args {
    old: PathBuf,
    new: PathBuf,
    #[arg(long, value_enum, default_value_t=Format::Text)]
    format: Format,
    #[arg(long, value_enum, default_value_t=Threshold::Breaking)]
    fail_on: Threshold,
}
#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}
#[derive(Clone, Copy, ValueEnum)]
enum Threshold {
    Breaking,
    Widening,
    Narrowing,
    Indeterminate,
    Never,
}
fn main() {
    let args = Args::parse();
    match compare_files(&args.old, &args.new) {
        Ok(report) => {
            let output = match args.format {
                Format::Text => Ok(render_text(&report)),
                Format::Json => stable_json(&report),
            };
            match output {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("serialization failed: {err}");
                    std::process::exit(2)
                }
            }
            let threshold = match args.fail_on {
                Threshold::Breaking => "breaking",
                Threshold::Widening => "widening",
                Threshold::Narrowing => "narrowing",
                Threshold::Indeterminate => "indeterminate",
                Threshold::Never => "never",
            };
            if severity_exits(&report, threshold) {
                std::process::exit(1)
            }
        }
        Err(err) => {
            eprintln!("schema comparison failed: {err}");
            std::process::exit(2)
        }
    }
}
