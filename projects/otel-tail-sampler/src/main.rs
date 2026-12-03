use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use otel_tail_sampler::{Config, Decision, Sampler, Span};

#[derive(Default)]
struct Args {
    input: Option<PathBuf>,
    config: Config,
}

fn usage() -> &'static str {
    "Usage: otel-tail-sampler [--input FILE|-] [--max-traces N] [--max-buffered-bytes N] \
     [--max-spans-per-trace N] [--idle-timeout-ms N] [--latency-threshold-ms N] \
     [--attribute KEY=VALUE]... [--sample-rate FLOAT] [--seed N] [--drop-errors]\n\
     Reads one JSON span per line and writes decision and summary JSONL to stdout."
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        config: Config::default(),
        ..Args::default()
    };
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        let value = |iter: &mut std::iter::Skip<std::env::Args>, flag: &str| {
            iter.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--input" | "-i" => {
                let path = value(&mut iter, &arg)?;
                if path != "-" {
                    args.input = Some(PathBuf::from(path));
                }
            }
            "--max-traces" => {
                args.config.max_traces = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--max-traces must be a positive integer".to_owned())?;
            }
            "--max-buffered-bytes" => {
                args.config.max_buffered_bytes = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--max-buffered-bytes must be a positive integer".to_owned())?;
            }
            "--max-spans-per-trace" => {
                args.config.max_spans_per_trace = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--max-spans-per-trace must be a positive integer".to_owned())?;
            }
            "--idle-timeout-ms" => {
                args.config.idle_timeout_ms = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--idle-timeout-ms must be a positive integer".to_owned())?;
            }
            "--latency-threshold-ms" => {
                args.config.latency_threshold_ms = Some(
                    value(&mut iter, &arg)?
                        .parse()
                        .map_err(|_| "--latency-threshold-ms must be an integer".to_owned())?,
                );
            }
            "--sample-rate" => {
                args.config.sample_rate = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--sample-rate must be a number from 0 to 1".to_owned())?;
            }
            "--seed" => {
                args.config.seed = value(&mut iter, &arg)?
                    .parse()
                    .map_err(|_| "--seed must be an unsigned integer".to_owned())?;
            }
            "--attribute" => {
                let pair = value(&mut iter, &arg)?;
                let (key, val) = pair
                    .split_once('=')
                    .ok_or_else(|| "--attribute must be KEY=VALUE".to_owned())?;
                if key.is_empty() {
                    return Err("--attribute key must not be empty".to_owned());
                }
                args.config
                    .attributes
                    .insert(key.to_owned(), val.to_owned());
            }
            "--drop-errors" => args.config.keep_errors = false,
            other => return Err(format!("unknown argument {other}\n{}", usage())),
        }
    }
    Ok(Some(args))
}

fn json_string(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() + 2);
    encoded.push('"');
    for character in value.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            character if character <= '\u{1f}' => {
                encoded.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => encoded.push(character),
        }
    }
    encoded.push('"');
    encoded
}

fn decision_json(decision: &Decision) -> String {
    let policies = decision
        .policies
        .iter()
        .map(|policy| {
            format!(
                "{{\"policy\":{},\"matched\":{},\"reason\":{}}}",
                json_string(&policy.policy),
                policy.matched,
                json_string(&policy.reason)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"type\":\"decision\",\"trace_id\":{},\"keep\":{},\"reason\":{},\"span_count\":{},\"incomplete\":{},\"policies\":[{}]}}",
        json_string(&decision.trace_id),
        decision.keep,
        json_string(&decision.reason),
        decision.span_count,
        decision.incomplete,
        policies
    )
}

fn emit_decisions(decisions: &[Decision]) -> Result<(), String> {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    for decision in decisions {
        writeln!(output, "{}", decision_json(decision))
            .map_err(|err| format!("cannot write decision: {err}"))?;
    }
    Ok(())
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let chunk_len = newline.map_or(available.len(), |index| index + 1);
        let new_total = total.checked_add(chunk_len).filter(|size| *size <= limit);
        let Some(new_total) = new_total else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSONL line exceeds --max-buffered-bytes",
            ));
        };
        line.extend_from_slice(&available[..chunk_len]);
        reader.consume(chunk_len);
        total = new_total;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

fn replay(args: Args) -> Result<(), String> {
    let max_line_bytes = args.config.max_buffered_bytes;
    let mut sampler = Sampler::new(args.config)?;
    let input: Box<dyn BufRead> = match args.input {
        Some(path) => {
            Box::new(BufReader::new(File::open(&path).map_err(|err| {
                format!("cannot open {}: {err}", path.display())
            })?))
        }
        None => Box::new(BufReader::new(io::stdin())),
    };
    let mut line = Vec::new();
    let mut reader = input;
    let mut line_number = 0;
    loop {
        line.clear();
        let read = read_bounded_line(&mut reader, &mut line, max_line_bytes)
            .map_err(|err| format!("failed reading JSONL: {err}"))?;
        if read == 0 {
            break;
        }
        line_number += 1;
        let record = std::str::from_utf8(&line)
            .map_err(|err| format!("line {line_number}: input is not valid UTF-8: {err}"))?;
        if record.trim().is_empty() {
            continue;
        }
        let span = Span::from_json(record)
            .map_err(|err| format!("line {line_number}: invalid span: {err}"))?;
        let decisions = sampler
            .ingest(span)
            .map_err(|err| format!("line {line_number}: {err}"))?;
        emit_decisions(&decisions)?;
    }
    emit_decisions(&sampler.finish())?;
    let stats = sampler.stats();
    let summary = format!(
        "{{\"type\":\"summary\",\"retained_traces\":{},\"dropped_traces\":{},\"memory_pressure_evictions\":{},\"received_spans\":{},\"buffered_traces\":{},\"buffered_bytes\":{}}}",
        stats.retained_traces,
        stats.dropped_traces,
        stats.memory_pressure_evictions,
        stats.received_spans,
        stats.buffered_traces,
        stats.buffered_bytes
    );
    let stdout = io::stdout();
    writeln!(stdout.lock(), "{summary}").map_err(|err| format!("cannot write summary: {err}"))
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(None) => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Ok(Some(args)) => match replay(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
