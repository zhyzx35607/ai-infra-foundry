use rpc_schema_evolution::{compare, parse, Policy, SeverityLevel};
use std::{env, fs, process::ExitCode};

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn severity(s: SeverityLevel) -> &'static str {
    match s {
        SeverityLevel::Error => "error",
        SeverityLevel::Warning => "warning",
        SeverityLevel::Info => "info",
    }
}
fn location(loc: &Option<rpc_schema_evolution::Location>) -> String {
    match loc {
        Some(l) => format!(
            "{{\"file\":{},\"line\":{},\"column\":{}}}",
            quote(&l.file),
            l.line,
            l.column
        ),
        None => "null".into(),
    }
}
fn json(report: &rpc_schema_evolution::Report) -> String {
    let diagnostics = report
        .diagnostics
        .iter()
        .map(|d| {
            format!(
                "{{\"code\":{},\"severity\":{},\"risk\":{},\"affects\":[{}],\"message\":{},\"baseline\":{},\"candidate\":{}}}",
                quote(&d.code),
                quote(severity(d.severity)),
                quote(&d.risk),
                d.affects.iter().map(|v| quote(v)).collect::<Vec<_>>().join(","),
                quote(&d.message),
                location(&d.baseline),
                location(&d.candidate)
            )
        })
        .collect::<Vec<_>>()
        .join(",\n  ");
    format!(
        "{{\n  \"compatible\":{},\n  \"directions\":{{\"old_reader_new_writer\":{},\"new_reader_old_writer\":{}}},\n  \"diagnostics\":[{}{}{}]\n}}",
        report.compatible,
        !report.diagnostics.iter().any(|d| d.severity == SeverityLevel::Error && d.affects.contains(&"old_reader_new_writer".to_string())),
        !report.diagnostics.iter().any(|d| d.severity == SeverityLevel::Error && d.affects.contains(&"new_reader_old_writer".to_string())),
        if diagnostics.is_empty() { "" } else { "\n  " },
        diagnostics,
        if diagnostics.is_empty() { "" } else { "\n" }
    )
}
fn run() -> Result<bool, String> {
    let mut args = env::args().skip(1);
    let baseline_path = args.next().ok_or_else(|| "usage: rpc-schema-evolution BASELINE CANDIDATE [--format text|json] [--breaking error|warning|info] [--required-addition-breaks] [--enum-addition-breaks]".to_string())?;
    let candidate_path = args
        .next()
        .ok_or_else(|| "candidate path is required".to_string())?;
    let mut format = "text".to_string();
    let mut breaking = SeverityLevel::Error;
    let mut required = false;
    let mut enum_breaks = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" => format = args.next().ok_or("--format requires text or json")?,
            "--breaking" => {
                breaking = match args.next().as_deref() {
                    Some("error") => SeverityLevel::Error,
                    Some("warning") => SeverityLevel::Warning,
                    Some("info") => SeverityLevel::Info,
                    _ => return Err("--breaking requires error, warning, or info".into()),
                }
            }
            "--required-addition-breaks" => required = true,
            "--enum-addition-breaks" => enum_breaks = true,
            _ => return Err(format!("unknown option '{arg}'")),
        }
    }
    if format != "text" && format != "json" {
        return Err("--format requires text or json".into());
    }
    let baseline_text =
        fs::read_to_string(&baseline_path).map_err(|e| format!("{baseline_path}: {e}"))?;
    let candidate_text =
        fs::read_to_string(&candidate_path).map_err(|e| format!("{candidate_path}: {e}"))?;
    let baseline = parse(&baseline_text, &baseline_path)?;
    let candidate = parse(&candidate_text, &candidate_path)?;
    let report = compare(
        &baseline,
        &candidate,
        Policy {
            breaking_severity: breaking,
            required_addition_breaks: required || baseline.syntax == "proto2",
            enum_addition_breaks: enum_breaks,
        },
    );
    if format == "json" {
        println!("{}", json(&report));
    } else {
        println!(
            "{}",
            if report.compatible {
                "COMPATIBLE"
            } else {
                "INCOMPATIBLE"
            }
        );
        for d in &report.diagnostics {
            let at = d
                .candidate
                .as_ref()
                .or(d.baseline.as_ref())
                .map(|l| format!("{}:{}:{}", l.file, l.line, l.column))
                .unwrap_or_default();
            println!("{} {} {} — {}", severity(d.severity), d.code, at, d.message);
        }
    }
    Ok(report.compatible)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("rpc-schema-evolution: {e}");
            ExitCode::from(2)
        }
    }
}
