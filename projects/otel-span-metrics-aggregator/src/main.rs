use std::env;
use std::fs::File;
use std::io::{self, Read, Write};

use otel_span_metrics_aggregator::{
    DecoderLimits, EngineConfig, LatePolicy, SpanDecoder, SpanMetricsEngine, WindowConfig,
};

const NANOS_PER_MILLISECOND: u64 = 1_000_000;

struct CliConfig {
    input_path: String,
    decoder_limits: DecoderLimits,
    engine_config: EngineConfig,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("span-metrics: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = parse_args(env::args().skip(1))?;
    let mut decoder = SpanDecoder::new(config.decoder_limits);
    let mut engine = SpanMetricsEngine::new(config.engine_config)?;
    let mut input: Box<dyn Read> = if config.input_path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(&config.input_path)?)
    };

    let mut buffer = [0u8; 8_192];
    loop {
        let bytes_read = input.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        process_decoder_results(decoder.feed(&buffer[..bytes_read]), &mut engine)?;
    }
    process_decoder_results(decoder.finish(), &mut engine)?;
    engine.finish();

    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, &engine.report())?;
    writeln!(output)?;
    Ok(())
}

fn process_decoder_results(
    results: Vec<
        Result<otel_span_metrics_aggregator::Span, otel_span_metrics_aggregator::DecoderDiagnostic>,
    >,
    engine: &mut SpanMetricsEngine,
) -> Result<(), Box<dyn std::error::Error>> {
    for result in results {
        match result {
            Ok(span) => engine.process_span(span)?,
            Err(diagnostic) => engine.record_decoder_diagnostic(diagnostic),
        }
    }
    Ok(())
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<CliConfig, Box<dyn std::error::Error>> {
    let mut args = args;
    let input_mode = args.next().ok_or_else(usage)?;
    if input_mode == "--help" || input_mode == "-h" {
        return Err(usage().into());
    }
    if input_mode != "json" && input_mode != "jsonl" {
        return Err("input mode must be json or jsonl".into());
    }
    let input_path = args.next().ok_or_else(usage)?;

    let mut decoder_limits = DecoderLimits::default();
    let mut window_size_ms = 60_000u64;
    let mut window_slide_ms = None;
    let mut allowed_lateness_ms = 5_000u64;
    let mut late_policy = LatePolicy::Drop;
    let mut max_series_per_window = 1_000usize;

    while let Some(option) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--window-size-ms" => window_size_ms = value.parse()?,
            "--window-slide-ms" => window_slide_ms = Some(value.parse::<u64>()?),
            "--allowed-lateness-ms" => allowed_lateness_ms = value.parse()?,
            "--late-policy" => {
                late_policy = match value.as_str() {
                    "drop" => LatePolicy::Drop,
                    "update" => LatePolicy::Update,
                    _ => return Err("late policy must be drop or update".into()),
                }
            }
            "--max-series" => max_series_per_window = value.parse()?,
            "--max-frame-bytes" => decoder_limits.max_frame_bytes = value.parse()?,
            "--max-attribute-bytes" => decoder_limits.max_attribute_bytes = value.parse()?,
            "--max-attributes" => decoder_limits.max_attributes = value.parse()?,
            _ => return Err(format!("unknown option {option:?}").into()),
        }
    }

    let window_size_nanos = to_nanos(window_size_ms, "window size")?;
    let window_slide_nanos = to_nanos(window_slide_ms.unwrap_or(window_size_ms), "window slide")?;
    let allowed_lateness_nanos = to_nanos(allowed_lateness_ms, "allowed lateness")?;
    let engine_config = EngineConfig {
        window: WindowConfig {
            size_nanos: window_size_nanos,
            slide_nanos: window_slide_nanos,
            allowed_lateness_nanos,
            late_policy,
        },
        max_series_per_window,
        ..EngineConfig::default()
    };
    Ok(CliConfig {
        input_path,
        decoder_limits,
        engine_config,
    })
}

fn to_nanos(milliseconds: u64, label: &str) -> Result<u64, Box<dyn std::error::Error>> {
    milliseconds
        .checked_mul(NANOS_PER_MILLISECOND)
        .ok_or_else(|| format!("{label} is too large to represent in nanoseconds").into())
}

fn usage() -> String {
    "usage: span-metrics <json|jsonl> <input-file|-> [--window-size-ms N] [--window-slide-ms N] [--allowed-lateness-ms N] [--late-policy drop|update] [--max-series N] [--max-frame-bytes N] [--max-attribute-bytes N] [--max-attributes N]".to_owned()
}
