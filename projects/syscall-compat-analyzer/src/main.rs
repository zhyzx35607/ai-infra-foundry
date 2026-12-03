use std::env;
use std::fs;
use std::process::ExitCode;
use syscall_compat_analyzer::{analyze, parse_input};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: syscall-compat-analyzer <input.json> [--format json|text]");
        return ExitCode::from(2);
    };
    let mut format = "text";
    while let Some(arg) = args.next() {
        if arg == "--format" {
            let Some(value) = args.next() else { eprintln!("--format requires json or text"); return ExitCode::from(2); };
            if value != "json" && value != "text" { eprintln!("format must be json or text"); return ExitCode::from(2); }
            format = if value == "json" { "json" } else { "text" };
        } else { eprintln!("unknown argument: {arg}"); return ExitCode::from(2); }
    }
    let contents = match fs::read_to_string(&path) { Ok(data) => data, Err(error) => { eprintln!("cannot read {path}: {error}"); return ExitCode::from(2); } };
    let input = match parse_input(&contents) { Ok(data) => data, Err(error) => { eprintln!("invalid input: {error}"); return ExitCode::from(2); } };
    let report = match analyze(&input) { Ok(report) => report, Err(error) => { eprintln!("analysis failed: {error}"); return ExitCode::from(2); } };
    if format == "json" {
        match serde_json::to_string_pretty(&report) { Ok(output) => println!("{output}"), Err(error) => { eprintln!("cannot encode report: {error}"); return ExitCode::from(2); } }
    } else {
        println!("{} [{}]", report.application, report.catalog_version);
        for summary in &report.summaries { println!("target={} arch={} profile={} required={}/{} findings={}", summary.target, summary.architecture, summary.profile, summary.allowed_required, summary.required, summary.finding_count); }
        for finding in &report.findings { println!("{} {} {}{}: {}", finding.severity.to_uppercase(), finding.id, finding.target, finding.syscall.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default(), finding.message); }
    }
    if report.findings.iter().any(|finding| finding.severity == "error") { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
