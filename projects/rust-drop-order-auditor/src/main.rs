use rust_drop_order_auditor::analyze;
use std::{env, fs, process::ExitCode};

fn run() -> Result<(), String> {
    let mut json = false;
    let mut path = None;
    let mut arguments = env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--format" => match arguments.next().as_deref() {
                Some("json") => json = true,
                Some("text") => json = false,
                Some(value) => return Err(format!("unsupported output format `{value}`")),
                None => return Err("--format requires `text` or `json`".into()),
            },
            "--help" | "-h" => {
                println!("usage: rust-drop-order-auditor [--json | --format text|json] <file.rs>");
                return Ok(());
            }
            value if value.starts_with('-') => return Err(format!("unknown option `{value}`")),
            value if path.is_none() => path = Some(value.to_owned()),
            value => return Err(format!("unexpected extra argument `{value}`")),
        }
    }
    let path = path.ok_or("usage: rust-drop-order-auditor [--json] <file.rs>")?;
    let source = fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
    let mut report = analyze(&source);
    report.file = Some(path.clone());
    if json {
        print!("{}", report.to_json());
    } else {
        for finding in &report.findings {
            println!(
                "{}:{}:{}: {}{} exits at {}:{} ({}, order {}, {}) — {}",
                path,
                finding.declaration_line,
                finding.declaration_column,
                finding.name,
                if finding.guard_like {
                    " [guard-like]"
                } else {
                    ""
                },
                finding.release_line,
                finding.release_column,
                finding.exit_kind,
                finding.order,
                finding.confidence,
                finding.explanation,
            );
        }
        for diagnostic in &report.diagnostics {
            eprintln!(
                "{}:{}:{}: diagnostic: {}",
                path, diagnostic.line, diagnostic.column, diagnostic.message
            );
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
