use regex_automaton_analyzer::{analyze, AnalysisOptions};
use std::io::{self, Write};

fn usage() -> &'static str {
    "Usage: regex-automaton-analyzer [--state-cap N] [--pattern] REGEX\n\
     Analyze a regular expression and emit a deterministic JSON report.\n\
     Options:\n\
       --state-cap N  Maximum retained DFA subsets (default: 4096)\n\
       --pattern      Treat the next argument as the pattern\n\
       --help         Show this help"
}

fn parse_args() -> Result<Option<(String, AnalysisOptions)>, String> {
    let mut arguments = std::env::args().skip(1);
    let mut pattern = None;
    let mut options = AnalysisOptions::default();
    let mut positional_only = false;
    let mut state_cap_set = false;

    while let Some(argument) = arguments.next() {
        if positional_only {
            if pattern.replace(argument).is_some() {
                return Err(format!("expected one pattern\n\n{}", usage()));
            }
            continue;
        }
        match argument.as_str() {
            "--help" | "-h" => return Ok(None),
            "--" => positional_only = true,
            "--pattern" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| "missing value for --pattern".to_owned())?;
                if pattern.replace(value).is_some() {
                    return Err("pattern specified more than once".to_owned());
                }
            }
            "--state-cap" => {
                if state_cap_set {
                    return Err("--state-cap may be specified only once".to_owned());
                }
                let value = arguments
                    .next()
                    .ok_or_else(|| "missing value for --state-cap".to_owned())?;
                options.state_cap = value
                    .parse()
                    .map_err(|_| "--state-cap requires a positive integer".to_owned())?;
                state_cap_set = true;
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option: {option}\n\n{}", usage()))
            }
            _ => {
                if pattern.replace(argument).is_some() {
                    return Err(format!("expected one pattern\n\n{}", usage()));
                }
            }
        }
    }

    let pattern = pattern.ok_or_else(|| format!("missing REGEX\n\n{}", usage()))?;
    Ok(Some((pattern, options)))
}

fn run() -> Result<(), String> {
    let Some((pattern, options)) = parse_args()? else {
        println!("{}", usage());
        return Ok(());
    };
    let report = analyze(&pattern, &options);
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output
        .write_all(report.to_json().as_bytes())
        .map_err(|error| format!("could not write report: {error}"))?;
    output
        .write_all(b"\n")
        .map_err(|error| format!("could not write report: {error}"))?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
