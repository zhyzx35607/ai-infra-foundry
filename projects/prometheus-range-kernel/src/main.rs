use prometheus_range_kernel::eval::{evaluate_direct, evaluate_sliding, EvaluationPoint};
use prometheus_range_kernel::functions::{EvalOutcome, RangeFunction};
use prometheus_range_kernel::model::{EvalConfig, RangeWindow, Sample, SampleValue, Series};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::str::FromStr;

fn main() {
    if let Err(error) = run() {
        eprintln!("prometheus-range-kernel: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        return Err(usage().into());
    };

    match command.as_str() {
        "eval" => run_eval(arguments),
        "verify" => run_verify(arguments),
        "--help" | "-h" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command {other}\n{}", usage()).into()),
    }
}

fn usage() -> &'static str {
    "Usage:\n  prometheus-range-kernel eval [PLAN.json]\n  prometheus-range-kernel verify --golden FILE --seed N --series N"
}

fn run_eval(mut arguments: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let input_path = arguments.next().map(PathBuf::from);
    if arguments.next().is_some() {
        return Err("eval accepts at most one plan file".into());
    }
    let mut input = String::new();
    match input_path {
        Some(path) => File::open(path)?.read_to_string(&mut input)?,
        None => io::stdin().read_to_string(&mut input)?,
    };
    let plan: QueryPlan = serde_json::from_str(&input)?;
    let function = RangeFunction::from_str(&plan.function)?;
    let config = EvalConfig::new(
        plan.evaluation.start_ms,
        plan.evaluation.end_ms,
        plan.evaluation.step_ms,
    )?;
    let mut results = Vec::with_capacity(plan.series.len());
    for series_input in plan.series {
        let series = build_series(series_input)?;
        let evaluation = evaluate_sliding(&series, function, config, plan.range_ms)?;
        results.push(JsonSeriesResult {
            labels: evaluation.labels,
            points: evaluation.points.into_iter().map(json_point).collect(),
        });
    }
    serde_json::to_writer_pretty(
        io::stdout().lock(),
        &JsonQueryResult {
            function: function.to_string(),
            results,
        },
    )?;
    println!();
    Ok(())
}

fn run_verify(mut arguments: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let mut golden_path = None;
    let mut seed = None;
    let mut series_count = None;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--golden" => {
                golden_path = Some(PathBuf::from(required_argument(&mut arguments, &argument)?))
            }
            "--seed" => seed = Some(parse_argument(&mut arguments, &argument)?),
            "--series" => series_count = Some(parse_argument(&mut arguments, &argument)?),
            other => return Err(format!("unknown verify option {other}").into()),
        }
    }

    let golden_path = golden_path.ok_or("verify requires --golden FILE")?;
    let seed = seed.ok_or("verify requires --seed N")?;
    let series_count = series_count.ok_or("verify requires --series N")?;
    let fixture: GoldenFixture = serde_json::from_reader(File::open(golden_path)?)?;
    if fixture.prometheus_version != "2.55.0" {
        return Err(format!(
            "golden fixture pins Prometheus {}, expected 2.55.0",
            fixture.prometheus_version
        )
        .into());
    }
    if fixture.prometheus_source
        != "https://github.com/prometheus/prometheus/blob/v2.55.0/promql/functions.go"
        || fixture.prometheus_release
            != "https://github.com/prometheus/prometheus/releases/tag/v2.55.0"
        || fixture.prometheus_release_artifact != "prometheus-2.55.0.linux-amd64.tar.gz"
        || fixture.prometheus_release_artifact_sha256
            != "7a6b6d5ea003e8d59def294392c64e28338da627bf760cf268e788d6a8832a23"
        || fixture.generation.trim().is_empty()
    {
        return Err("golden fixture must identify the pinned source and generation method".into());
    }
    if !fixture.absolute_tolerance.is_finite()
        || !fixture.relative_tolerance.is_finite()
        || fixture.absolute_tolerance < 0.0
        || fixture.relative_tolerance < 0.0
    {
        return Err("golden tolerances must be finite and nonnegative".into());
    }

    for case in &fixture.cases {
        verify_case(case, &fixture)?;
    }
    verify_evaluators(seed, series_count)?;
    println!(
        "verified {} golden cases and {series_count} generated series (seed {seed})",
        fixture.cases.len()
    );
    Ok(())
}

fn verify_case(case: &GoldenCase, fixture: &GoldenFixture) -> Result<(), Box<dyn Error>> {
    let function = RangeFunction::from_str(&case.function)?;
    let range = RangeWindow::ending_at(case.evaluation_ms, case.range_ms)?;
    let series = build_series(SeriesInput {
        labels: case.labels.clone(),
        samples: case.samples.clone(),
    })?;
    let actual = prometheus_range_kernel::functions::evaluate_range(
        function,
        series.samples_in(range),
        range,
    );
    match (&case.expected.value, &case.expected.status, actual) {
        (Some(expected), None, EvalOutcome::Value(actual))
            if within_tolerance(
                *expected,
                actual,
                fixture.absolute_tolerance,
                fixture.relative_tolerance,
            ) =>
        {
            Ok(())
        }
        (None, Some(expected), outcome) if outcome_name(&outcome) == expected => Ok(()),
        (Some(expected), None, EvalOutcome::Value(actual)) => Err(format!(
            "golden case {} differs: expected {expected}, got {actual}",
            case.name
        )
        .into()),
        (Some(_), None, outcome) => Err(format!(
            "golden case {} expected a value, got {}",
            case.name,
            outcome_name(&outcome)
        )
        .into()),
        (None, Some(expected), outcome) => Err(format!(
            "golden case {} expected status {expected}, got {}",
            case.name,
            outcome_name(&outcome)
        )
        .into()),
        (None, None, _) | (Some(_), Some(_), _) => Err(format!(
            "golden case {} must specify exactly one of expected.value or expected.status",
            case.name
        )
        .into()),
    }
}

fn verify_evaluators(seed: u64, series_count: usize) -> Result<(), Box<dyn Error>> {
    let config = EvalConfig::new(20_000, 40_000, 500)?;
    let mut random = DeterministicRandom::new(seed);
    let functions = [
        RangeFunction::Rate,
        RangeFunction::Increase,
        RangeFunction::Delta,
        RangeFunction::Irate,
        RangeFunction::LastOverTime,
    ];
    for series_index in 0..series_count {
        let mut samples = Vec::with_capacity(51);
        let mut value = random.next_f64() * 100.0;
        for sample_index in 0..=50 {
            let timestamp_ms = sample_index * 1_000;
            if sample_index == 25 && series_index % 29 == 0 {
                samples.push(Sample {
                    timestamp_ms,
                    value: SampleValue::Stale,
                });
            } else if sample_index == 31 && series_index % 17 == 0 {
                samples.push(Sample {
                    timestamp_ms,
                    value: SampleValue::Float(f64::NAN),
                });
            } else if sample_index == 34 && series_index % 19 == 0 {
                samples.push(Sample {
                    timestamp_ms,
                    value: SampleValue::Float(f64::INFINITY),
                });
            } else {
                let change = random.next_f64() * 8.0;
                value = if series_index % 2 == 0 && sample_index % 13 == 0 {
                    change
                } else {
                    value + change
                };
                samples.push(Sample {
                    timestamp_ms,
                    value: SampleValue::Float(value),
                });
            }
        }
        let mut labels = BTreeMap::new();
        labels.insert("series".to_owned(), series_index.to_string());
        let series = Series::new(labels, samples)?;
        let function = functions[series_index % functions.len()];
        let sliding = evaluate_sliding(&series, function, config, 10_000)?;
        let direct = evaluate_direct(&series, function, config, 10_000)?;
        if sliding.points.len() != direct.points.len() {
            return Err(
                format!("generated series {series_index} has mismatched step counts").into(),
            );
        }
        for (point_index, (sliding, direct)) in
            sliding.points.iter().zip(&direct.points).enumerate()
        {
            if sliding.timestamp_ms != direct.timestamp_ms
                || !outcomes_identical(&sliding.outcome, &direct.outcome)
            {
                return Err(format!(
                    "generated series {series_index} differs at point {point_index}: {:?} vs {:?}",
                    sliding, direct
                )
                .into());
            }
        }
    }
    Ok(())
}

fn outcomes_identical(left: &EvalOutcome, right: &EvalOutcome) -> bool {
    match (left, right) {
        (EvalOutcome::Value(left), EvalOutcome::Value(right)) => left.to_bits() == right.to_bits(),
        (EvalOutcome::InsufficientSamples, EvalOutcome::InsufficientSamples)
        | (EvalOutcome::StaleSeries, EvalOutcome::StaleSeries)
        | (EvalOutcome::NonFiniteInput, EvalOutcome::NonFiniteInput)
        | (EvalOutcome::InvalidWindow, EvalOutcome::InvalidWindow) => true,
        _ => false,
    }
}

fn within_tolerance(expected: f64, actual: f64, absolute: f64, relative: f64) -> bool {
    if !expected.is_finite() || !actual.is_finite() {
        return false;
    }
    (expected - actual).abs() <= absolute + relative * expected.abs().max(actual.abs())
}

fn outcome_name(outcome: &EvalOutcome) -> &'static str {
    match outcome {
        EvalOutcome::Value(_) => "value",
        EvalOutcome::InsufficientSamples => "insufficient_samples",
        EvalOutcome::StaleSeries => "stale_series",
        EvalOutcome::NonFiniteInput => "nonfinite_input",
        EvalOutcome::InvalidWindow => "invalid_window",
    }
}

fn build_series(input: SeriesInput) -> Result<Series, Box<dyn Error>> {
    let samples = input
        .samples
        .into_iter()
        .map(|sample| {
            let value = match (sample.value, sample.stale) {
                (Some(_), Some(true)) => {
                    return Err("sample cannot contain both value and stale=true".to_owned())
                }
                (Some(value), _) => SampleValue::Float(value),
                (None, Some(true)) => SampleValue::Stale,
                (None, _) => return Err("sample requires value or stale=true".to_owned()),
            };
            Ok(Sample {
                timestamp_ms: sample.timestamp_ms,
                value,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Series::new(input.labels, samples)?)
}

fn json_point(point: EvaluationPoint) -> JsonPoint {
    let result = match point.outcome {
        EvalOutcome::Value(value) => JsonOutcome::Value(value),
        EvalOutcome::InsufficientSamples => JsonOutcome::InsufficientSamples,
        EvalOutcome::StaleSeries => JsonOutcome::StaleSeries,
        EvalOutcome::NonFiniteInput => JsonOutcome::NonfiniteInput,
        EvalOutcome::InvalidWindow => JsonOutcome::InvalidWindow,
    };
    JsonPoint {
        evaluation_ms: point.timestamp_ms,
        result,
    }
}

fn required_argument(
    arguments: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<String, Box<dyn Error>> {
    arguments
        .next()
        .ok_or_else(|| format!("{option} requires a value").into())
}

fn parse_argument<T: FromStr>(
    arguments: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<T, Box<dyn Error>> {
    required_argument(arguments, option)?
        .parse()
        .map_err(|_| format!("invalid value for {option}").into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryPlan {
    function: String,
    range_ms: i64,
    evaluation: EvaluationInput,
    series: Vec<SeriesInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationInput {
    start_ms: i64,
    end_ms: i64,
    step_ms: i64,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeriesInput {
    #[serde(default)]
    labels: BTreeMap<String, String>,
    samples: Vec<SampleInput>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleInput {
    timestamp_ms: i64,
    value: Option<f64>,
    stale: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoldenFixture {
    prometheus_version: String,
    prometheus_release: String,
    prometheus_release_artifact: String,
    prometheus_release_artifact_sha256: String,
    prometheus_source: String,
    generation: String,
    absolute_tolerance: f64,
    relative_tolerance: f64,
    cases: Vec<GoldenCase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoldenCase {
    name: String,
    function: String,
    range_ms: i64,
    evaluation_ms: i64,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    samples: Vec<SampleInput>,
    expected: GoldenExpected,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoldenExpected {
    value: Option<f64>,
    status: Option<String>,
}

#[derive(Serialize)]
struct JsonQueryResult {
    function: String,
    results: Vec<JsonSeriesResult>,
}

#[derive(Serialize)]
struct JsonSeriesResult {
    labels: BTreeMap<String, String>,
    points: Vec<JsonPoint>,
}

#[derive(Serialize)]
struct JsonPoint {
    evaluation_ms: i64,
    result: JsonOutcome,
}

#[derive(Serialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
enum JsonOutcome {
    Value(f64),
    InsufficientSamples,
    StaleSeries,
    NonfiniteInput,
    InvalidWindow,
}

struct DeterministicRandom {
    state: u64,
}

impl DeterministicRandom {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut value = self.state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.state = value;
        value
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64)
    }
}
