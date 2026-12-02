use quic_qlog_recovery_analyzer::{analyze_jsonl, DEFAULT_MAX_LINE_BYTES};
use std::io;

fn main() {
    if let Err(error) = run() {
        eprintln!("qlog-recovery-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut max_line = DEFAULT_MAX_LINE_BYTES;
    let mut selected = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-line-bytes" => max_line = args.next().ok_or("missing byte limit")?.parse()?,
            "--episode" => selected = Some(args.next().ok_or("missing episode id")?.parse::<usize>()?),
            "-h" | "--help" => {
                println!("Usage: qlog-recovery-analyzer [--max-line-bytes N] [--episode ID] < events.jsonl");
                return Ok(());
            }
            other => return Err(format!("unknown option: {other}").into()),
        }
    }
    let report = analyze_jsonl(io::stdin().lock(), max_line)?;
    if let Some(id) = selected {
        if let Some(episode) = report.episodes.iter().find(|episode| episode.id == id) {
            println!("{}", serde_json::to_string_pretty(episode)?);
        } else {
            return Err(format!("episode {id} does not exist").into());
        }
    } else {
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(())
}
