use regex_automaton_analyzer::analyze;
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut cap = 10_000usize;
    let mut pattern = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--state-cap" {
            match args.next().and_then(|value| value.parse::<usize>().ok()) {
                Some(value) if value > 0 => cap = value,
                _ => { eprintln!("--state-cap requires a positive integer"); return ExitCode::from(2); }
            }
        } else if pattern.replace(arg).is_some() {
            eprintln!("usage: regex-automaton-analyzer [--state-cap N] PATTERN");
            return ExitCode::from(2);
        }
    }
    let Some(pattern) = pattern else { eprintln!("usage: regex-automaton-analyzer [--state-cap N] PATTERN"); return ExitCode::from(2); };
    let report = analyze(&pattern, cap);
    println!("{}", report.to_json());
    ExitCode::SUCCESS
}
