use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMode {
    Exact,
    HyperLogLog { precision: u8 },
}

#[derive(Clone, Debug)]
pub struct AnalyzerOptions {
    pub count_mode: CountMode,
    pub max_exact_series: usize,
    pub max_tracked_values: usize,
    pub max_line_bytes: usize,
    pub max_metrics: usize,
    pub max_attributes_per_metric: usize,
    pub top_n: usize,
    pub lowercase_values: bool,
    pub trim_values: bool,
    pub budgets: BTreeMap<String, u64>,
}

impl Default for AnalyzerOptions {
    fn default() -> Self {
        Self {
            count_mode: CountMode::HyperLogLog { precision: 12 },
            max_exact_series: 1_000_000,
            max_tracked_values: 256,
            max_line_bytes: 1024 * 1024,
            max_metrics: 10_000,
            max_attributes_per_metric: 256,
            top_n: 20,
            lowercase_values: false,
            trim_values: true,
            budgets: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub mode: String,
    pub count_kind: String,
    pub estimator: Option<String>,
    pub precision: Option<u8>,
    pub relative_standard_error: Option<f64>,
    pub relative_error_confidence: Option<String>,
    pub max_line_bytes: usize,
    pub samples: u64,
    pub malformed_samples: u64,
    pub metrics: Vec<MetricReport>,
}

#[derive(Debug, Serialize)]
pub struct MetricReport {
    pub metric: String,
    pub count_kind: String,
    pub series_count: u64,
    pub budget: Option<u64>,
    pub over_budget: bool,
    pub attributes: Vec<AttributeReport>,
    pub top_combinations: Vec<CombinationCount>,
}

#[derive(Debug, Serialize)]
pub struct CombinationCount {
    /// Canonically sorted attribute/value pairs, serialized as an object in the report.
    pub attributes: BTreeMap<String, String>,
    pub samples: u64,
    pub error_bound: u64,
}

#[derive(Debug, Serialize)]
pub struct AttributeReport {
    pub attribute: String,
    pub distinct_values: u64,
    pub top_values: Vec<ValueCount>,
}

#[derive(Debug, Serialize)]
pub struct ValueCount {
    pub value: String,
    pub samples: u64,
    pub error_bound: u64,
}

#[derive(Debug)]
pub enum AnalyzeError {
    Io(io::Error),
    Invalid(String),
}

impl std::fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Invalid(message) => write!(f, "{message}"),
        }
    }
}
impl std::error::Error for AnalyzeError {}
impl From<io::Error> for AnalyzeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Default)]
struct Hll {
    registers: Vec<u8>,
}

impl Hll {
    fn new(precision: u8) -> Self {
        Self {
            registers: vec![0; 1usize << precision],
        }
    }

    fn insert(&mut self, bytes: &[u8], precision: u8) {
        let hash = stable_hash(bytes);
        let index = (hash >> (64 - precision)) as usize;
        let remainder = hash << precision;
        let rank = (remainder.leading_zeros() + 1).min(64 - u32::from(precision) + 1) as u8;
        self.registers[index] = self.registers[index].max(rank);
    }

    fn estimate(&self) -> u64 {
        let m = self.registers.len() as f64;
        let alpha = match self.registers.len() {
            16 => 0.673,
            32 => 0.697,
            64 => 0.709,
            _ => 0.7213 / (1.0 + 1.079 / m),
        };
        let sum: f64 = self
            .registers
            .iter()
            .map(|r| 2f64.powi(-i32::from(*r)))
            .sum();
        let raw = alpha * m * m / sum;
        let zeroes = self.registers.iter().filter(|r| **r == 0).count() as f64;
        let corrected = if raw <= 2.5 * m && zeroes > 0.0 {
            m * (m / zeroes).ln()
        } else {
            raw
        };
        corrected.round().max(0.0) as u64
    }
}

enum Counter {
    Exact(std::collections::HashSet<Vec<u8>>),
    Approx(Hll, u8),
}

impl Counter {
    fn new(mode: CountMode) -> Self {
        match mode {
            CountMode::Exact => Self::Exact(std::collections::HashSet::new()),
            CountMode::HyperLogLog { precision } => Self::Approx(Hll::new(precision), precision),
        }
    }
    fn insert(&mut self, key: Vec<u8>, exact_limit: usize) -> Result<(), AnalyzeError> {
        match self {
            Self::Exact(set) => {
                set.insert(key);
                if set.len() > exact_limit {
                    return Err(AnalyzeError::Invalid(format!(
                        "exact series limit {exact_limit} exceeded"
                    )));
                }
            }
            Self::Approx(hll, precision) => hll.insert(&key, *precision),
        }
        Ok(())
    }
    fn count(&self) -> u64 {
        match self {
            Self::Exact(set) => set.len() as u64,
            Self::Approx(hll, _) => hll.estimate(),
        }
    }
    fn exact_size(&self) -> Option<usize> {
        match self {
            Self::Exact(set) => Some(set.len()),
            Self::Approx(_, _) => None,
        }
    }
}

#[derive(Default)]
struct MetricData {
    series: Option<Counter>,
    dimensions: BTreeMap<String, DimensionData>,
    combinations: HashMap<Vec<u8>, (BTreeMap<String, String>, u64)>,
}

struct DimensionData {
    distinct: Counter,
    counts: HashMap<String, (u64, u64)>,
    total_values: u64,
}

impl Default for DimensionData {
    fn default() -> Self {
        Self {
            distinct: Counter::new(CountMode::Exact),
            counts: HashMap::new(),
            total_values: 0,
        }
    }
}

pub fn analyze<R: BufRead>(reader: R, options: &AnalyzerOptions) -> Result<Report, AnalyzeError> {
    if options.max_line_bytes == 0 {
        return Err(AnalyzeError::Invalid(
            "max_line_bytes must be positive".into(),
        ));
    }
    if options.max_line_bytes == usize::MAX {
        return Err(AnalyzeError::Invalid(
            "max_line_bytes must be smaller than the platform maximum".into(),
        ));
    }
    if let CountMode::HyperLogLog { precision } = options.count_mode {
        if !(4..=18).contains(&precision) {
            return Err(AnalyzeError::Invalid(
                "HyperLogLog precision must be between 4 and 18".into(),
            ));
        }
    }
    let mut metrics: BTreeMap<String, MetricData> = BTreeMap::new();
    let mut samples = 0u64;
    let mut malformed = 0u64;
    let mut line = Vec::new();
    let mut input = reader;
    loop {
        line.clear();
        let bytes = read_limited_line(&mut input, options.max_line_bytes + 1, &mut line)?;
        if bytes == 0 {
            break;
        }
        if line.len() > options.max_line_bytes {
            return Err(AnalyzeError::Invalid(format!(
                "input line exceeds max_line_bytes ({})",
                options.max_line_bytes
            )));
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let parsed: Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(_) => {
                malformed += 1;
                continue;
            }
        };
        let Some(object) = parsed.as_object() else {
            malformed += 1;
            continue;
        };
        let Some(metric) = object.get("metric").and_then(Value::as_str) else {
            malformed += 1;
            continue;
        };
        let Some(attributes) = object.get("attributes").and_then(Value::as_object) else {
            malformed += 1;
            continue;
        };
        samples += 1;
        let normalized = normalize_attributes(attributes, options);
        let encoded =
            serde_json::to_vec(&normalized).expect("JSON value serialization is infallible");
        if !metrics.contains_key(metric) && metrics.len() >= options.max_metrics {
            return Err(AnalyzeError::Invalid(format!(
                "metric limit {} exceeded",
                options.max_metrics
            )));
        }
        let data = metrics.entry(metric.to_owned()).or_default();
        let new_attributes = normalized
            .keys()
            .filter(|name| !data.dimensions.contains_key(*name))
            .count();
        if data.dimensions.len().saturating_add(new_attributes) > options.max_attributes_per_metric
        {
            return Err(AnalyzeError::Invalid(format!(
                "attribute limit {} exceeded for metric {metric}",
                options.max_attributes_per_metric
            )));
        }
        let counter = data
            .series
            .get_or_insert_with(|| Counter::new(options.count_mode));
        counter.insert(encoded, options.max_exact_series)?;
        for (name, value) in &normalized {
            let text = scalar_text(value);
            let dimension = data.dimensions.entry(name.clone()).or_default();
            if dimension.total_values == 0 {
                dimension.distinct = Counter::new(options.count_mode);
            }
            dimension
                .distinct
                .insert(text.as_bytes().to_vec(), options.max_exact_series)?;
            if dimension
                .distinct
                .exact_size()
                .is_some_and(|n| n > options.max_exact_series)
            {
                return Err(AnalyzeError::Invalid(format!(
                    "exact distinct-value limit {} exceeded for metric {metric} attribute {name}",
                    options.max_exact_series
                )));
            }
            dimension.total_values += 1;
            if let Some((count, _)) = dimension.counts.get_mut(&text) {
                *count += 1;
            } else if dimension.counts.len() < options.max_tracked_values {
                dimension.counts.insert(text, (1, 0));
            } else if let Some((minimum, count)) =
                dimension
                    .counts
                    .iter()
                    .min_by(|(a_value, a_count), (b_value, b_count)| {
                        a_count.cmp(b_count).then_with(|| a_value.cmp(b_value))
                    })
            {
                let minimum = minimum.clone();
                let next_count = count.0 + 1;
                let error = count.0;
                dimension.counts.remove(&minimum);
                dimension.counts.insert(text, (next_count, error));
            }
        }
        // Track the complete normalized attribute set as a bounded heavy-hitter. This
        // highlights recurring joint combinations without retaining every series.
        let combination: BTreeMap<String, String> = normalized
            .iter()
            .map(|(name, value)| (name.clone(), scalar_text(value)))
            .collect();
        let combination_key =
            serde_json::to_vec(&combination).expect("JSON value serialization is infallible");
        let max_combinations = options.max_tracked_values;
        if let Some((_, count)) = data.combinations.get_mut(&combination_key) {
            *count += 1;
        } else if data.combinations.len() < max_combinations {
            data.combinations.insert(combination_key, (combination, 1));
        } else if let Some(minimum) = data
            .combinations
            .iter()
            .min_by(|(a_key, (_, a_count)), (b_key, (_, b_count))| {
                a_count.cmp(b_count).then_with(|| a_key.cmp(b_key))
            })
            .map(|(key, (_, count))| (key.clone(), *count))
        {
            data.combinations.remove(&minimum.0);
            data.combinations
                .insert(combination_key, (combination, minimum.1 + 1));
        }
    }
    let precision = match options.count_mode {
        CountMode::Exact => None,
        CountMode::HyperLogLog { precision } => Some(precision),
    };
    let mut result = Vec::new();
    for (metric, data) in metrics {
        let series_count = data.series.as_ref().map_or(0, Counter::count);
        let budget = options.budgets.get(&metric).copied();
        let attributes = data
            .dimensions
            .into_iter()
            .map(|(attribute, dimension)| {
                let mut top_values: Vec<_> = dimension
                    .counts
                    .into_iter()
                    .map(|(value, (samples, error_bound))| ValueCount {
                        value,
                        error_bound,
                        samples,
                    })
                    .collect();
                top_values.sort_by(|a, b| {
                    b.samples
                        .cmp(&a.samples)
                        .then_with(|| a.value.cmp(&b.value))
                });
                top_values.truncate(options.top_n);
                AttributeReport {
                    attribute,
                    distinct_values: dimension.distinct.count(),
                    top_values,
                }
            })
            .collect();
        let mut top_combinations: Vec<_> = data
            .combinations
            .into_values()
            .map(|(attributes, samples)| CombinationCount {
                attributes,
                error_bound: if precision.is_some() {
                    samples.saturating_sub(1)
                } else {
                    0
                },
                samples,
            })
            .collect();
        top_combinations.sort_by(|a, b| {
            b.samples
                .cmp(&a.samples)
                .then_with(|| a.attributes.cmp(&b.attributes))
        });
        top_combinations.truncate(options.top_n);
        result.push(MetricReport {
            metric,
            count_kind: if precision.is_some() {
                "estimate"
            } else {
                "exact"
            }
            .to_owned(),
            series_count,
            budget,
            over_budget: budget.is_some_and(|limit| series_count > limit),
            attributes,
            top_combinations,
        });
    }
    let (mode, relative_standard_error) = match precision {
        None => ("exact".to_owned(), None),
        Some(p) => (
            "hyperloglog".to_owned(),
            Some(1.04 / (2f64.powf(f64::from(p) / 2.0))),
        ),
    };
    Ok(Report {
        mode,
        count_kind: if precision.is_some() {
            "estimate"
        } else {
            "exact"
        }
        .to_owned(),
        estimator: precision.map(|_| "HyperLogLog (FNV-1a with SplitMix64 finalizer)".to_owned()),
        precision,
        relative_standard_error,
        relative_error_confidence: precision.map(|_| "one standard error (asymptotic)".to_owned()),
        max_line_bytes: options.max_line_bytes,
        samples,
        malformed_samples: malformed,
        metrics: result,
    })
}

fn read_limited_line<R: BufRead>(
    reader: &mut R,
    limit: usize,
    line: &mut Vec<u8>,
) -> io::Result<usize> {
    let mut bytes = 0;
    while bytes < limit {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |newline| newline + 1)
            .min(limit - bytes);
        line.extend_from_slice(&available[..take]);
        let has_newline = available.get(take.wrapping_sub(1)) == Some(&b'\n');
        reader.consume(take);
        bytes += take;
        if has_newline {
            break;
        }
    }
    Ok(bytes)
}

fn normalize_attributes(
    attributes: &Map<String, Value>,
    options: &AnalyzerOptions,
) -> BTreeMap<String, Value> {
    attributes
        .iter()
        .map(|(key, value)| {
            let name = if options.lowercase_values {
                key.to_lowercase()
            } else {
                key.clone()
            };
            let value = match value {
                Value::String(text) => {
                    let trimmed = if options.trim_values {
                        text.trim()
                    } else {
                        text.as_str()
                    };
                    Value::String(if options.lowercase_values {
                        trimmed.to_lowercase()
                    } else {
                        trimmed.to_owned()
                    })
                }
                _ => value.clone(),
            };
            (name, value)
        })
        .collect()
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    // FNV is deterministic but its low-order patterns are unsuitable as direct
    // sketch input for structured identifiers. Apply a SplitMix64 finalizer.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d049bb133111eb);
    hash ^ (hash >> 31)
}
