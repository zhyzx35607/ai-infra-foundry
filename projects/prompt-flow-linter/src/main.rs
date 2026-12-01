use prompt_flow_linter::analyze_json;
use std::{env, fs, io::{self, Read}, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let format = match args.next().as_deref() {
        Some("--format") => match args.next().as_deref() { Some("json") => "json", Some("text") => "text", _ => return usage() },
        Some("--help") | Some("-h") => { print_usage(); return ExitCode::SUCCESS; }
        Some(path) => { let input = match read_input(path) { Ok(v) => v, Err(e) => { eprintln!("{e}"); return ExitCode::from(2); } }; return run(&input, "text"); }
        None => { let mut input = String::new(); if let Err(e) = io::stdin().read_to_string(&mut input) { eprintln!("failed to read stdin: {e}"); return ExitCode::from(2); } return run(&input, "json"); }
    };
    let Some(path) = args.next() else { return usage() };
    if args.next().is_some() { return usage(); }
    match read_input(&path) { Ok(input) => run(&input, format), Err(e) => { eprintln!("{e}"); ExitCode::from(2) } }
}

fn read_input(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
}

fn run(input: &str, format: &str) -> ExitCode {
    match analyze_json(input) {
        Err(error) => { eprintln!("{error}"); ExitCode::from(2) }
        Ok(findings) => {
            if format == "json" { println!("{}", serde_json::to_string_pretty(&findings).expect("findings serialize")); }
            else if findings.is_empty() { println!("No prompt-flow trust-boundary violations."); }
            else { for f in &findings { println!("{}:{}: {} {} [{}] via {}", f.location.component, f.location.line, f.severity, f.message, f.policy_id, f.path.join(" -> ")); } }
            if findings.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) }
        }
    }
}

fn usage() -> ExitCode { print_usage(); ExitCode::from(2) }
fn print_usage() { eprintln!("Usage: prompt-flow-linter [--format json|text] <flow.json>\n       prompt-flow-linter [--format json|text] < flow.json"); }
