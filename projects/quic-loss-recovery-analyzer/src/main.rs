use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

use quic_loss_recovery_analyzer::{analyze_jsonl, AnalysisLimits};

fn main() {
    if let Err(error) = run() {
        eprintln!("quic-loss-recovery-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut limits = AnalysisLimits::default();
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            print_help();
            return Ok(());
        }
        if let Some(flag) = argument.strip_prefix("--") {
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for --{flag}"))?;
            let parsed = value
                .parse::<usize>()
                .map_err(|_| format!("--{flag} requires a non-negative integer"))?;
            match flag {
                "max-line-bytes" => limits.max_line_bytes = parsed,
                "max-events" => limits.max_events = parsed,
                "max-connections" => limits.max_connections = parsed,
                "max-packets" => limits.max_packets = parsed,
                "max-ack-ranges" => limits.max_ack_ranges = parsed,
                "max-diagnostics" => limits.max_diagnostics = parsed,
                _ => return Err(format!("unknown option --{flag}").into()),
            }
        } else if input.replace(PathBuf::from(argument)).is_some() {
            return Err("provide at most one input path".into());
        }
    }

    let report = match input {
        Some(path) if path.as_os_str() != "-" => {
            analyze_jsonl(BufReader::new(File::open(path)?), limits)?
        }
        _ => analyze_jsonl(io::stdin().lock(), limits)?,
    };
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    Ok(())
}

fn print_help() {
    println!(
        "Usage: quic-loss-recovery-analyzer [OPTIONS] [INPUT|-]\n\
         Reads JSONL from INPUT (or stdin) and writes a deterministic JSON report.\n\n\
         Options:\n\
         --max-line-bytes N    Maximum buffered bytes per JSONL record (default 1048576)\n\
         --max-events N        Maximum input records (default 100000)\n\
         --max-connections N   Maximum tracked connections (default 1024)\n\
         --max-packets N       Maximum retained packets across all connections (default 100000)\n\
         --max-ack-ranges N    Maximum ACK ranges per event (default 256)\n\
         --max-diagnostics N   Maximum diagnostic details retained (default 20000)"
    );
}
