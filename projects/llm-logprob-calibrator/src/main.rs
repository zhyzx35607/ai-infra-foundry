use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, ValueEnum};
use llm_logprob_calibrator::calibration::{IsotonicMap, TemperatureMap};
use llm_logprob_calibrator::metrics::{evaluate, MetricConfig, MetricReport};
use llm_logprob_calibrator::schema::{parse_jsonl_line, TraceRecord, MAX_JSONL_LINE_BYTES};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

const MAX_DATASET_TRACES: usize = 100_000;
const MAX_DATASET_TOKENS: usize = 5_000_000;

#[derive(Debug, Parser)]
#[command(
    name = "llm-logprob-calibrator",
    version,
    about = "Evaluate and calibrate token confidence traces"
)]
struct Args {
    /// JSON Lines input, one bounded trace per line.
    #[arg(long)]
    input: PathBuf,
    /// Fraction of sequence IDs reserved for held-out evaluation.
    #[arg(long, default_value_t = 0.2)]
    holdout_fraction: f64,
    /// Fixed-width reliability bins.
    #[arg(long, default_value_t = 15)]
    bins: usize,
    /// Equal-mass adaptive ECE bins.
    #[arg(long, default_value_t = 15)]
    adaptive_bins: usize,
    /// Maximum buckets retained for adaptive ECE and coverage-risk curves.
    #[arg(long, default_value_t = 4096)]
    histogram_bins: usize,
    /// Recommend the widest confidence threshold with at most this held-out risk.
    #[arg(long, default_value_t = 0.1)]
    max_selective_risk: f64,
    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
    /// Write output here instead of stdout.
    #[arg(long)]
    output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Json,
    Table,
}

#[derive(Debug, Serialize)]
struct EvaluationReport {
    report_version: u32,
    trace_count: usize,
    token_count: usize,
    masked_token_count: usize,
    observed_token_count: usize,
    training_sequence_count: usize,
    heldout_sequence_count: usize,
    holdout_fraction: f64,
    metric_config: MetricConfig,
    temperature_map: TemperatureMap,
    isotonic_map: IsotonicMap,
    isotonic_monotone: bool,
    heldout: ModelComparison,
    by_task: BTreeMap<String, Option<ComparisonSummary>>,
    by_sequence: BTreeMap<String, Option<ComparisonSummary>>,
    threshold_recommendation: Option<ThresholdRecommendation>,
}

#[derive(Debug, Serialize)]
struct ModelComparison {
    baseline: MetricReport,
    temperature_scaled: MetricReport,
    isotonic: MetricReport,
}

#[derive(Debug, Serialize)]
struct ComparisonSummary {
    baseline: MetricSummary,
    temperature_scaled: MetricSummary,
    isotonic: MetricSummary,
}

#[derive(Debug, Serialize)]
struct MetricSummary {
    count: u64,
    nll: f64,
    brier_score: f64,
    expected_calibration_error: f64,
    adaptive_expected_calibration_error: f64,
    perplexity: f64,
}

#[derive(Debug, Serialize)]
struct ThresholdRecommendation {
    calibrated_with: &'static str,
    max_selective_risk: f64,
    minimum_confidence: f64,
    coverage: f64,
    observed_risk: f64,
    accepted: u64,
}

impl From<&MetricReport> for MetricSummary {
    fn from(report: &MetricReport) -> Self {
        Self {
            count: report.count,
            nll: report.nll,
            brier_score: report.brier_score,
            expected_calibration_error: report.expected_calibration_error,
            adaptive_expected_calibration_error: report.adaptive_expected_calibration_error,
            perplexity: report.perplexity,
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.holdout_fraction.is_finite()
            && args.holdout_fraction > 0.0
            && args.holdout_fraction < 1.0,
        "holdout-fraction must be finite and strictly between 0 and 1"
    );
    ensure!(
        args.max_selective_risk.is_finite() && (0.0..=1.0).contains(&args.max_selective_risk),
        "max-selective-risk must be finite and in [0, 1]"
    );

    let config = MetricConfig {
        bins: args.bins,
        adaptive_bins: args.adaptive_bins,
        histogram_bins: args.histogram_bins,
    };
    // Validate the metric configuration before reading a potentially large file.
    let _ = llm_logprob_calibrator::metrics::MetricAccumulator::new(config)?;
    let traces = read_traces(&args.input)?;
    let (training_sequences, heldout_sequences) = split_sequences(&traces, args.holdout_fraction);
    ensure!(
        !training_sequences.is_empty(),
        "deterministic split produced no training sequences; change holdout-fraction or sequence IDs"
    );
    ensure!(
        !heldout_sequences.is_empty(),
        "deterministic split produced no held-out sequences; change holdout-fraction or sequence IDs"
    );

    let training_observations = training_sequences
        .iter()
        .flat_map(|trace| trace.observations());
    let temperature_map = TemperatureMap::fit(training_observations)?;
    let isotonic_map = IsotonicMap::fit(
        training_sequences
            .iter()
            .flat_map(|trace| trace.observations()),
    )?;
    temperature_map.validate()?;
    isotonic_map.validate()?;

    let heldout = compare(&heldout_sequences, config, &temperature_map, &isotonic_map)?;
    let mut by_task = BTreeMap::new();
    let mut tasks: BTreeMap<String, Vec<&TraceRecord>> = BTreeMap::new();
    for trace in &heldout_sequences {
        tasks.entry(trace.task.clone()).or_default().push(*trace);
    }
    for (task, traces) in tasks {
        by_task.insert(
            task,
            compare_summary(&traces, config, &temperature_map, &isotonic_map)?,
        );
    }

    let mut by_sequence = BTreeMap::new();
    let mut sequences: BTreeMap<String, Vec<&TraceRecord>> = BTreeMap::new();
    for trace in &heldout_sequences {
        sequences
            .entry(trace.sequence_id.clone())
            .or_default()
            .push(*trace);
    }
    for (sequence_id, traces) in sequences {
        by_sequence.insert(
            sequence_id,
            compare_summary(&traces, config, &temperature_map, &isotonic_map)?,
        );
    }

    let token_count = traces.iter().map(|trace| trace.tokens.len()).sum();
    let observed_token_count = traces
        .iter()
        .map(|trace| trace.tokens.iter().filter(|token| token.mask).count())
        .sum();
    let report = EvaluationReport {
        report_version: 1,
        trace_count: traces.len(),
        token_count,
        masked_token_count: token_count - observed_token_count,
        observed_token_count,
        training_sequence_count: unique_sequence_count(&training_sequences),
        heldout_sequence_count: unique_sequence_count(&heldout_sequences),
        holdout_fraction: args.holdout_fraction,
        metric_config: config,
        temperature_map,
        isotonic_monotone: report_isotonic_monotone(&isotonic_map),
        isotonic_map,
        threshold_recommendation: recommend_threshold(
            &heldout.isotonic.coverage_risk,
            args.max_selective_risk,
        ),
        heldout,
        by_task,
        by_sequence,
    };

    match args.output {
        Some(path) => {
            let file =
                File::create(&path).with_context(|| format!("create output {}", path.display()))?;
            write_report(BufWriter::new(file), &report, args.format)?;
        }
        None => write_report(io::stdout().lock(), &report, args.format)?,
    }
    Ok(())
}

fn read_traces(path: &PathBuf) -> Result<Vec<TraceRecord>> {
    let file = File::open(path).with_context(|| format!("open input {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut traces = Vec::new();
    let mut total_tokens = 0usize;
    let mut line_number = 0usize;
    while read_bounded_line(&mut reader, &mut line)? {
        line_number += 1;
        if line.is_empty() {
            bail!("input line {line_number} is empty");
        }
        let text = std::str::from_utf8(&line)
            .with_context(|| format!("input line {line_number} is not valid UTF-8"))?;
        let trace = parse_jsonl_line(text)
            .with_context(|| format!("invalid trace on input line {line_number}"))?;
        total_tokens = total_tokens
            .checked_add(trace.tokens.len())
            .context("token count overflow")?;
        ensure!(
            total_tokens <= MAX_DATASET_TOKENS,
            "input exceeds the dataset limit of {MAX_DATASET_TOKENS} tokens"
        );
        traces.push(trace);
        ensure!(
            traces.len() <= MAX_DATASET_TRACES,
            "input exceeds the dataset limit of {MAX_DATASET_TRACES} traces"
        );
    }
    ensure!(!traces.is_empty(), "input contains no traces");
    Ok(traces)
}

/// Reads one UTF-8 line while enforcing the schema byte cap before extending
/// the line buffer. A newline is excluded from the cap.
fn read_bounded_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(!line.is_empty());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let content_length = newline.unwrap_or(available.len());
        if line.len().saturating_add(content_length) > MAX_JSONL_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("JSONL line exceeds {MAX_JSONL_LINE_BYTES} bytes"),
            ));
        }
        line.extend_from_slice(&available[..content_length]);
        let consumed = content_length + usize::from(newline.is_some());
        reader.consume(consumed);
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(true);
        }
    }
}

fn split_sequences(
    traces: &[TraceRecord],
    holdout_fraction: f64,
) -> (Vec<&TraceRecord>, Vec<&TraceRecord>) {
    let mut training = Vec::new();
    let mut heldout = Vec::new();
    for trace in traces {
        if is_heldout(&trace.sequence_id, holdout_fraction) {
            heldout.push(trace);
        } else {
            training.push(trace);
        }
    }
    (training, heldout)
}

fn is_heldout(sequence_id: &str, holdout_fraction: f64) -> bool {
    // FNV-1a is specified here instead of DefaultHasher so assignments remain
    // stable across Rust versions and process runs.
    let mut hash = 0xcbf29ce484222325u64;
    for byte in sequence_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    // FNV alone preserves too much correlation for IDs with a shared prefix;
    // the fixed SplitMix64 finalizer disperses nearby hashes into the interval.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d049bb133111eb);
    hash ^= hash >> 31;
    let unit_interval = (hash as f64) / (u64::MAX as f64);
    unit_interval < holdout_fraction
}

fn compare(
    traces: &[&TraceRecord],
    config: MetricConfig,
    temperature: &TemperatureMap,
    isotonic: &IsotonicMap,
) -> Result<ModelComparison> {
    let baseline = evaluate(traces.iter().flat_map(|trace| trace.observations()), config)?;
    let temperature_scaled = evaluate(
        traces
            .iter()
            .flat_map(|trace| trace.observations())
            .map(|mut observation| {
                observation.probability = temperature.apply(observation.probability);
                observation
            }),
        config,
    )?;
    let isotonic = evaluate(
        traces
            .iter()
            .flat_map(|trace| trace.observations())
            .map(|mut observation| {
                observation.probability = isotonic.apply(observation.probability);
                observation
            }),
        config,
    )?;
    Ok(ModelComparison {
        baseline,
        temperature_scaled,
        isotonic,
    })
}

fn compare_summary(
    traces: &[&TraceRecord],
    config: MetricConfig,
    temperature: &TemperatureMap,
    isotonic: &IsotonicMap,
) -> Result<Option<ComparisonSummary>> {
    let observation_count: usize = traces
        .iter()
        .map(|trace| trace.observations().count())
        .sum();
    if observation_count == 0 {
        return Ok(None);
    }
    // No more histogram buckets can be occupied than there are observations.
    // This keeps per-sequence reporting bounded when a dataset has many short
    // sequences while preserving the configured fixed-width reliability bins.
    let mut slice_config = config;
    slice_config.adaptive_bins = slice_config.adaptive_bins.min(observation_count);
    slice_config.histogram_bins = slice_config.histogram_bins.min(observation_count);
    let comparison = compare(traces, slice_config, temperature, isotonic)?;
    Ok(Some(ComparisonSummary {
        baseline: (&comparison.baseline).into(),
        temperature_scaled: (&comparison.temperature_scaled).into(),
        isotonic: (&comparison.isotonic).into(),
    }))
}

fn unique_sequence_count(traces: &[&TraceRecord]) -> usize {
    traces
        .iter()
        .map(|trace| trace.sequence_id.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

fn report_isotonic_monotone(map: &IsotonicMap) -> bool {
    map.values.windows(2).all(|pair| pair[0] <= pair[1])
        && map.thresholds.windows(2).all(|pair| pair[0] < pair[1])
}

fn recommend_threshold(
    curve: &[llm_logprob_calibrator::metrics::CoverageRiskPoint],
    max_risk: f64,
) -> Option<ThresholdRecommendation> {
    curve
        .iter()
        .filter(|point| point.risk <= max_risk)
        .max_by(|left, right| {
            left.coverage
                .total_cmp(&right.coverage)
                .then_with(|| right.threshold.total_cmp(&left.threshold))
        })
        .map(|point| ThresholdRecommendation {
            calibrated_with: "isotonic",
            max_selective_risk: max_risk,
            minimum_confidence: point.threshold,
            coverage: point.coverage,
            observed_risk: point.risk,
            accepted: point.accepted,
        })
}

fn write_report(
    mut writer: impl Write,
    report: &EvaluationReport,
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => serde_json::to_writer_pretty(&mut writer, report)?,
        OutputFormat::Table => write_table(&mut writer, report)?,
    }
    writeln!(writer)?;
    writer.flush()?;
    Ok(())
}

fn write_table(writer: &mut impl Write, report: &EvaluationReport) -> Result<()> {
    writeln!(
        writer,
        "Held-out token calibration ({} observed tokens; {} train / {} held-out sequences)",
        report.heldout.baseline.count,
        report.training_sequence_count,
        report.heldout_sequence_count
    )?;
    writeln!(
        writer,
        "{:<20} {:>12} {:>12} {:>12} {:>12} {:>12}",
        "model", "NLL", "Brier", "ECE", "adaptive ECE", "perplexity"
    )?;
    for (name, metrics) in [
        ("baseline", &report.heldout.baseline),
        ("temperature", &report.heldout.temperature_scaled),
        ("isotonic", &report.heldout.isotonic),
    ] {
        writeln!(
            writer,
            "{name:<20} {:>12.6} {:>12.6} {:>12.6} {:>12.6} {:>12.6}",
            metrics.nll,
            metrics.brier_score,
            metrics.expected_calibration_error,
            metrics.adaptive_expected_calibration_error,
            metrics.perplexity
        )?;
    }
    writeln!(writer, "\nIsotonic reliability bins:")?;
    writeln!(
        writer,
        "{:<8} {:>10} {:>16} {:>12}",
        "range", "count", "confidence", "accuracy"
    )?;
    for bin in &report.heldout.isotonic.reliability {
        if bin.count == 0 {
            continue;
        }
        writeln!(
            writer,
            "{:>3.0}%–{:>3.0}% {:>10} {:>16.6} {:>12.6}",
            bin.lower * 100.0,
            bin.upper * 100.0,
            bin.count,
            bin.mean_confidence.unwrap_or_default(),
            bin.accuracy.unwrap_or_default()
        )?;
    }
    writeln!(writer, "\nTask slices (held-out):")?;
    writeln!(
        writer,
        "{:<24} {:>10} {:>12} {:>12} {:>12}",
        "task", "tokens", "base NLL", "temp NLL", "iso NLL"
    )?;
    for (task, comparison) in &report.by_task {
        if let Some(comparison) = comparison {
            writeln!(
                writer,
                "{:<24} {:>10} {:>12.6} {:>12.6} {:>12.6}",
                task,
                comparison.baseline.count,
                comparison.baseline.nll,
                comparison.temperature_scaled.nll,
                comparison.isotonic.nll
            )?;
        } else {
            writeln!(
                writer,
                "{:<24} {:>10} {:>12} {:>12} {:>12}",
                task, 0, "n/a", "n/a", "n/a"
            )?;
        }
    }
    match &report.threshold_recommendation {
        Some(recommendation) => writeln!(
            writer,
            "\nRecommended isotonic confidence threshold: {:.6} (coverage {:.3}, observed risk {:.3}; target risk {:.3})",
            recommendation.minimum_confidence,
            recommendation.coverage,
            recommendation.observed_risk,
            recommendation.max_selective_risk
        )?,
        None => writeln!(
            writer,
            "\nNo confidence threshold met the requested selective risk on held-out data."
        )?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_split_is_stable_and_groups_repeated_ids() {
        assert_eq!(is_heldout("sequence-a", 0.3), is_heldout("sequence-a", 0.3));
        let trace = |sequence_id: &str| TraceRecord {
            schema_version: 1,
            sequence_id: sequence_id.to_string(),
            task: "qa".to_string(),
            metadata: BTreeMap::new(),
            tokens: vec![],
        };
        let traces = vec![trace("same"), trace("same")];
        let (training, heldout) = split_sequences(&traces, 0.5);
        assert!(training.is_empty() || training.len() == 2);
        assert!(heldout.is_empty() || heldout.len() == 2);
        assert_ne!(training.is_empty(), heldout.is_empty());
    }

    #[test]
    fn bounded_reader_rejects_oversized_line_before_completing_it() {
        let oversized = vec![b'a'; MAX_JSONL_LINE_BYTES + 1];
        let mut reader = io::Cursor::new(oversized);
        let error = read_bounded_line(&mut reader, &mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
