use serde::Serialize;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use tail_sampling_engine::{Decision, EngineConfig, Metrics, Sampler, Span};

const MAX_LINE_BYTES: usize = 1_048_576;
const MAX_CONFIG_BYTES: u64 = 1_048_576;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let config_path = parse_args()?;
    let config = match config_path {
        Some(path) => read_config(path)?,
        None => EngineConfig::default(),
    };
    let mut sampler = Sampler::new(config)?;
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut line_number = 0usize;
    let mut line = Vec::new();

    while let Some(record) = read_bounded_line(&mut input, &mut line, MAX_LINE_BYTES)? {
        line_number += 1;
        if record.too_long {
            emit_diagnostic(
                &mut output,
                line_number,
                &format!("record exceeds {MAX_LINE_BYTES} byte limit"),
            )?;
            continue;
        }
        if record.bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let span = match serde_json::from_slice::<Span>(&record.bytes) {
            Ok(span) => span,
            Err(error) => {
                emit_diagnostic(
                    &mut output,
                    line_number,
                    &format!("invalid span JSON: {error}"),
                )?;
                continue;
            }
        };

        let observed_at = span.observed_at_ms.unwrap_or(span.timestamp_ms);
        for decision in sampler.advance_time(observed_at) {
            emit_decision(&mut output, &decision)?;
        }
        for decision in sampler.ingest(span) {
            emit_decision(&mut output, &decision)?;
        }
    }

    for decision in sampler.flush() {
        emit_decision(&mut output, &decision)?;
    }
    emit_metrics(&mut output, &sampler.metrics())?;
    Ok(())
}

fn parse_args() -> Result<Option<PathBuf>, Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut config_path = None;
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            print_help();
            std::process::exit(0);
        }
        if argument == "--config" {
            if config_path.is_some() {
                return Err("--config may be supplied only once".into());
            }
            config_path = Some(PathBuf::from(
                args.next().ok_or("--config requires a path")?,
            ));
            continue;
        }
        return Err(format!("unknown argument {:?}", argument).into());
    }
    Ok(config_path)
}

fn print_help() {
    println!(
        "tail-sampling-engine [--config FILE]\n\nReads span JSONL from stdin and writes decision JSONL to stdout.\nWithout --config, the engine's default configuration is used."
    );
}

fn read_config(path: PathBuf) -> Result<EngineConfig, Box<dyn Error>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!("configuration exceeds {MAX_CONFIG_BYTES} byte limit").into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

struct BoundedLine {
    bytes: Vec<u8>,
    too_long: bool,
}

/// Consume one complete input line while retaining at most `max_bytes` payload bytes.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<BoundedLine>> {
    line.clear();
    let mut saw_input = false;
    let mut too_long = false;

    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            if !saw_input {
                return Ok(None);
            }
            break;
        }

        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(buffer.len(), |index| index + 1);
        let payload_length = newline.unwrap_or(consumed);
        saw_input = true;

        if !too_long {
            if payload_length > max_bytes.saturating_sub(line.len()) {
                too_long = true;
                line.clear();
            } else {
                line.extend_from_slice(&buffer[..payload_length]);
            }
        }

        reader.consume(consumed);
        if newline.is_some() {
            break;
        }
    }

    if !too_long && line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Some(BoundedLine {
        bytes: std::mem::take(line),
        too_long,
    }))
}

#[derive(Serialize)]
struct DecisionRecord<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    decision: &'a Decision,
}

fn emit_decision<W: Write>(writer: &mut W, decision: &Decision) -> io::Result<()> {
    let record = DecisionRecord {
        kind: if decision.sampled {
            "trace_retained"
        } else {
            "trace_dropped"
        },
        decision,
    };
    write_json_line(writer, &record)
}

#[derive(Serialize)]
struct DiagnosticRecord<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    line: usize,
    message: &'a str,
}

fn emit_diagnostic<W: Write>(writer: &mut W, line: usize, message: &str) -> io::Result<()> {
    write_json_line(
        writer,
        &DiagnosticRecord {
            kind: "diagnostic",
            line,
            message,
        },
    )
}

#[derive(Serialize)]
struct MetricsRecord<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    metrics: &'a Metrics,
}

fn emit_metrics<W: Write>(writer: &mut W, metrics: &Metrics) -> io::Result<()> {
    write_json_line(
        writer,
        &MetricsRecord {
            kind: "metrics",
            metrics,
        },
    )
}

fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}
