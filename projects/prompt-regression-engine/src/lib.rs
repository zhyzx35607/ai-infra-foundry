use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::BufRead;

pub const CONFIG_VERSION: u32 = 1;
pub const MAX_LINE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub ignore_paths: BTreeSet<String>,
    #[serde(default)]
    pub required_paths: BTreeSet<String>,
    #[serde(default)]
    pub numeric_tolerances: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    pub text: TextConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self { version: CONFIG_VERSION, ignore_paths: BTreeSet::new(), required_paths: BTreeSet::new(), numeric_tolerances: Default::default(), text: TextConfig::default() }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextConfig {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub threshold: f64,
}

fn default_mode() -> String { "normalized".into() }
impl Default for TextConfig { fn default() -> Self { Self { mode: default_mode(), threshold: 1.0 } } }

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub expected: Value,
    pub actual: Value,
    pub config: Config,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding { pub path: String, pub kind: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome { pub passed: bool, pub score: f64, pub classification: String, pub findings: Vec<Finding> }

pub fn read_corpus<R: BufRead>(reader: R, max_cases: usize) -> Result<Vec<Case>, String> {
    let mut cases = Vec::new();
    for (line_index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", line_index + 1))?;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {} exceeds {MAX_LINE_BYTES} bytes", line_index + 1)); }
        if line.trim().is_empty() { continue; }
        if cases.len() >= max_cases { return Err(format!("corpus exceeds case limit {max_cases}")); }
        let case: Case = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_index + 1))?;
        validate_case(&case).map_err(|e| format!("line {}: {e}", line_index + 1))?;
        cases.push(case);
    }
    Ok(cases)
}

fn validate_case(case: &Case) -> Result<(), String> {
    if case.id.trim().is_empty() { return Err("case id must not be empty".into()); }
    if case.config.version != CONFIG_VERSION { return Err(format!("unsupported config version {}", case.config.version)); }
    if !case.config.text.threshold.is_finite() || !(0.0..=1.0).contains(&case.config.text.threshold) { return Err("text threshold must be between 0 and 1".into()); }
    if !["exact", "normalized", "token_overlap"].contains(&case.config.text.mode.as_str()) { return Err(format!("unsupported text mode '{}'", case.config.text.mode)); }
    for (path, tolerance) in &case.config.numeric_tolerances {
        if !path.starts_with('/') || !tolerance.is_finite() || *tolerance < 0.0 { return Err(format!("invalid numeric tolerance at '{path}'")); }
    }
    Ok(())
}

pub fn compare(case: &Case) -> Outcome {
    let mut findings = Vec::new();
    if !(case.expected.is_string() && case.actual.is_string()) {
        compare_value(&case.expected, &case.actual, "", &case.config, &mut findings);
    }
    for path in &case.config.required_paths {
        if at_path(&case.actual, path).is_none() && !findings.iter().any(|finding| finding.path == *path) { findings.push(Finding { path: path.clone(), kind: "required_missing".into() }); }
    }
    let text_result = if let (Some(expected), Some(actual)) = (case.expected.as_str(), case.actual.as_str()) {
        Some(text_score(expected, actual, &case.config.text.mode))
    } else { None };
    let (score, classification) = match text_result {
        Some(score) => (score, if score >= case.config.text.threshold { "pass" } else { "text_below_threshold" }.into()),
        None => (if findings.is_empty() { 1.0 } else { 0.0 }, if findings.is_empty() { "pass" } else { "structural_mismatch" }.into()),
    };
    let passed = findings.is_empty() && classification == "pass";
    Outcome { passed, score, classification, findings }
}

fn compare_value(expected: &Value, actual: &Value, path: &str, config: &Config, out: &mut Vec<Finding>) {
    if config.ignore_paths.contains(path) { return; }
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                let child = format!("{path}/{escaped}");
                match (a.get(key), b.get(key)) {
                    (Some(left), Some(right)) => compare_value(left, right, &child, config, out),
                    (Some(_), None) => out.push(Finding { path: child, kind: "missing".into() }),
                    (None, Some(_)) => out.push(Finding { path: child, kind: "unexpected".into() }),
                    _ => unreachable!(),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() { out.push(Finding { path: format!("{path}/length"), kind: "array_length".into() }); }
            for index in 0..a.len().min(b.len()) { compare_value(&a[index], &b[index], &format!("{path}/{index}"), config, out); }
        }
        (Value::Number(a), Value::Number(b)) => {
            let tolerance = config.numeric_tolerances.get(path).copied().unwrap_or(0.0);
            let difference = (a.as_f64().unwrap_or(f64::NAN) - b.as_f64().unwrap_or(f64::NAN)).abs();
            let boundary_slack = f64::EPSILON * a.as_f64().unwrap_or(0.0).abs().max(b.as_f64().unwrap_or(0.0).abs()).max(1.0) * 2.0;
            if difference - tolerance > boundary_slack { out.push(Finding { path: display_path(path), kind: "numeric_mismatch".into() }); }
        }
        _ if expected == actual => {},
        _ => out.push(Finding { path: display_path(path), kind: "value_mismatch".into() }),
    }
}

fn display_path(path: &str) -> String { if path.is_empty() { "/".into() } else { path.into() } }
fn at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    if path.is_empty() { return Some(current); }
    for part in path.strip_prefix('/')?.split('/') {
        let key = part.replace("~1", "/").replace("~0", "~");
        current = match current { Value::Object(map) => map.get(&key)?, Value::Array(array) => array.get(key.parse::<usize>().ok()?)?, _ => return None };
    }
    Some(current)
}

pub fn text_score(expected: &str, actual: &str, mode: &str) -> f64 {
    match mode {
        "exact" => f64::from(expected == actual),
        "normalized" => f64::from(normalize(expected) == normalize(actual)),
        "token_overlap" => {
            let left: BTreeSet<_> = normalize(expected).split_whitespace().map(str::to_owned).collect();
            let right: BTreeSet<_> = normalize(actual).split_whitespace().map(str::to_owned).collect();
            if left.is_empty() && right.is_empty() { 1.0 } else { left.intersection(&right).count() as f64 / left.union(&right).count() as f64 }
        }
        _ => 0.0,
    }
}

fn normalize(text: &str) -> String { text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase() }

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structural_paths_and_tolerance_boundary_are_stable() {
        let case = Case { id: "x".into(), expected: json!({"score": 1.0, "meta": {"x": 1}}), actual: json!({"score": 1.1, "meta": {}}), config: Config { numeric_tolerances: [("/score".into(), 0.1)].into(), ..Config::default() } };
        let result = compare(&case);
        assert_eq!(result.findings, vec![Finding { path: "/meta/x".into(), kind: "missing".into() }]);
        assert_eq!(result.classification, "structural_mismatch");
    }

    #[test]
    fn token_score_and_bounded_reader_behave_explicitly() {
        assert_eq!(text_score("A b", "b c", "token_overlap"), 1.0 / 3.0);
        let line = r#"{"id":"case","expected":{},"actual":{},"config":{"version":1}}"#;
        assert!(read_corpus(line.as_bytes(), 1).is_ok());
        assert!(read_corpus(line.as_bytes(), 0).is_err());
    }
}
