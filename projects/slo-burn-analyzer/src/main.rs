use slo_burn_analyzer::{Analyzer, BreachInterval, Event, SloConfig};
use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

fn main() {
    if let Err(error) = run() {
        eprintln!("slo-burn-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut config_path = None;
    let mut input_path = "-".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => config_path = Some(args.next().ok_or("missing config path")?),
            "--input" => input_path = args.next().ok_or("missing input path")?,
            "-h" | "--help" => {
                println!(
                    "Usage: slo-burn-analyzer --config FILE [--input FILE|-] < events.jsonl\n\nReads timestamped good/bad event counts as JSONL and writes completed breach intervals as JSONL."
                );
                return Ok(());
            }
            other => return Err(format!("unknown option: {other}").into()),
        }
    }

    let config_path = config_path.ok_or("missing required --config FILE")?;
    let config: SloConfig = serde_json::from_reader(BufReader::new(File::open(config_path)?))?;
    let mut analyzer = Analyzer::new(config)?;
    let source: Box<dyn BufRead> = if input_path == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        Box::new(BufReader::new(File::open(input_path)?))
    };

    let stdout = io::stdout();
    let mut output = stdout.lock();
    for (index, line) in source.lines().enumerate() {
        let line_number = index + 1;
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(&line)
            .map_err(|error| format!("input line {line_number}: {error}"))?;
        let update = analyzer
            .push(event)
            .map_err(|error| format!("input line {line_number}: {error}"))?;
        for timestamp_ms in &update.dropped_late_events {
            eprintln!(
                "slo-burn-analyzer: input line {line_number}: dropped late event at {timestamp_ms} ms"
            );
        }
        write_intervals(&mut output, update.intervals)?;
    }

    let update = analyzer.finish()?;
    write_intervals(&mut output, update.intervals)?;
    output.flush()?;
    Ok(())
}

fn write_intervals(
    output: &mut impl Write,
    intervals: Vec<BreachInterval>,
) -> Result<(), Box<dyn Error>> {
    for interval in intervals {
        serde_json::to_writer(&mut *output, &interval)?;
        output.write_all(b"\n")?;
    }
    Ok(())
}
