use prefix_cache_isolation_auditor::{
    analyze, parse_input, render_report, Severity, MAX_JSON_BYTES,
};
use std::{
    env,
    fs::File,
    io::{self, Read},
    process,
};

#[derive(Debug)]
struct Args {
    input: String,
    fail_on: Severity,
}

fn usage() -> &'static str {
    "usage: prefix-cache-auditor [--input PATH|-] [--fail-on info|low|medium|high|critical]"
}

fn parse_args() -> Result<Args, String> {
    let mut input = "-".to_owned();
    let mut fail_on = Severity::High;
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--input" => {
                input = args
                    .next()
                    .ok_or_else(|| format!("--input requires a path\n{}", usage()))?;
            }
            "--fail-on" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--fail-on requires a severity\n{}", usage()))?;
                fail_on = Severity::parse(&value)
                    .ok_or_else(|| format!("invalid severity '{value}'\n{}", usage()))?;
            }
            _ => return Err(format!("unknown argument '{argument}'\n{}", usage())),
        }
    }
    Ok(Args { input, fail_on })
}

fn read_input(path: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    if path == "-" {
        io::stdin()
            .take((MAX_JSON_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("could not read standard input: {error}"))?;
    } else {
        File::open(path)
            .map_err(|error| format!("could not read {path}: {error}"))?
            .take((MAX_JSON_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("could not read {path}: {error}"))?;
    }
    if bytes.len() > MAX_JSON_BYTES {
        return Err(format!("JSON input exceeds {MAX_JSON_BYTES} byte limit"));
    }
    Ok(bytes)
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let input = parse_input(&read_input(&args.input)?)?;
    let report = analyze(&input);
    println!("{}", render_report(&report, args.fail_on));
    Ok(report
        .findings
        .iter()
        .any(|finding| finding.severity >= args.fail_on))
}

fn main() {
    if env::args()
        .skip(1)
        .any(|argument| argument == "-h" || argument == "--help")
    {
        println!("{}", usage());
        return;
    }
    match run() {
        Ok(true) => process::exit(2),
        Ok(false) => {}
        Err(error) => {
            eprintln!("error: {error}");
            process::exit(1);
        }
    }
}
