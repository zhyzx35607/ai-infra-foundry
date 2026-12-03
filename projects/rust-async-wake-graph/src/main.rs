use rust_async_wake_graph::{analyze, Limits};
use std::{env, fs::File, io::BufReader, path::PathBuf, process::ExitCode};
fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: rust-async-wake-graph INPUT [--max-bytes N] [--max-events N] [--max-line-bytes N] [--max-identifier-bytes N]");
        return ExitCode::from(2);
    };
    let mut limits = Limits::default();
    while let Some(flag) = args.next() {
        let Some(value) = args.next() else {
            eprintln!("missing value for {flag}");
            return ExitCode::from(2);
        };
        let parsed = value.parse::<u64>();
        match (flag.as_str(), parsed) {
            ("--max-bytes", Ok(v)) => limits.max_bytes = v,
            ("--max-events", Ok(v)) => limits.max_events = v as usize,
            ("--max-line-bytes", Ok(v)) => limits.max_line_bytes = v as usize,
            ("--max-identifier-bytes", Ok(v)) => limits.max_identifier_bytes = v as usize,
            _ => {
                eprintln!("invalid option or value: {flag} {value}");
                return ExitCode::from(2);
            }
        }
    }
    match File::open(PathBuf::from(path)).and_then(|f| analyze(BufReader::new(f), limits)) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serialization")
            );
            if report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("limit exceeded"))
            {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
