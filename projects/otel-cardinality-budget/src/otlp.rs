//! Bounded parser for the OTLP JSON `ExportMetricsServiceRequest` shape.
//!
//! Parsing is intentionally independent of generated OTLP protobuf types so fixtures
//! can be inspected without a collector dependency.
use serde_json::Value;
use std::{error::Error, fmt};

/// Default maximum input accepted by [`parse_otlp_json`].
pub const DEFAULT_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    pub max_bytes: usize,
}
impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_INPUT_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub key: String,
    /// Canonical JSON encoding of the OTLP `AnyValue` payload.
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataPoint {
    pub attributes: Vec<Attribute>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metric {
    pub name: String,
    pub data_points: Vec<DataPoint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeMetrics {
    pub scope_name: Option<String>,
    pub metrics: Vec<Metric>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceMetrics {
    pub resource_attributes: Vec<Attribute>,
    pub scopes: Vec<ScopeMetrics>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetricData {
    pub resources: Vec<ResourceMetrics>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    InputTooLarge { actual: usize, limit: usize },
    InvalidJson(String),
    InvalidStructure { path: String, message: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { actual, limit } => {
                write!(f, "input is {actual} bytes; limit is {limit} bytes")
            }
            Self::InvalidJson(message) => write!(f, "invalid JSON: {message}"),
            Self::InvalidStructure { path, message } => {
                write!(f, "invalid OTLP metrics structure at {path}: {message}")
            }
        }
    }
}
impl Error for ParseError {}

/// Parse and validate bounded OTLP JSON metric data.
pub fn parse_otlp_json(input: &[u8], limits: ParseLimits) -> Result<MetricData, ParseError> {
    if input.len() > limits.max_bytes {
        return Err(ParseError::InputTooLarge {
            actual: input.len(),
            limit: limits.max_bytes,
        });
    }
    let value: Value =
        serde_json::from_slice(input).map_err(|err| ParseError::InvalidJson(err.to_string()))?;
    let root = object(&value, "$", "expected an object")?;
    let resources = array(required(root, "resourceMetrics", "$")?, "$.resourceMetrics")?;
    let mut result = MetricData::default();
    for (ri, resource_metrics) in resources.iter().enumerate() {
        let path = format!("$.resourceMetrics[{ri}]");
        let rm = object(resource_metrics, &path, "expected an object")?;
        let resource_attributes = match rm.get("resource") {
            Some(v) => parse_attributes_field(
                object(v, &format!("{path}.resource"), "expected an object")?,
                "attributes",
                &format!("{path}.resource"),
            )?,
            None => Vec::new(),
        };
        let scopes_value = required(rm, "scopeMetrics", &path)?;
        let scopes_array = array(scopes_value, &format!("{path}.scopeMetrics"))?;
        let mut scopes = Vec::with_capacity(scopes_array.len());
        for (si, scope_metrics) in scopes_array.iter().enumerate() {
            let spath = format!("{path}.scopeMetrics[{si}]");
            let scope = object(scope_metrics, &spath, "expected an object")?;
            let scope_name = match scope.get("scope") {
                Some(s) => {
                    let scope_obj = object(s, &format!("{spath}.scope"), "expected an object")?;
                    optional_string(scope_obj, "name", &format!("{spath}.scope"))?
                }
                None => None,
            };
            let metric_values = array(
                required(scope, "metrics", &spath)?,
                &format!("{spath}.metrics"),
            )?;
            let mut metrics = Vec::with_capacity(metric_values.len());
            for (mi, metric_value) in metric_values.iter().enumerate() {
                let mpath = format!("{spath}.metrics[{mi}]");
                let metric_obj = object(metric_value, &mpath, "expected an object")?;
                let name = required_string(metric_obj, "name", &mpath)?;
                // OTLP metrics encode points under one of gauge, sum, histogram,
                // exponentialHistogram, or summary. Exactly one data-bearing arm is required.
                let arms = [
                    "gauge",
                    "sum",
                    "histogram",
                    "exponentialHistogram",
                    "summary",
                ];
                let found: Vec<_> = arms
                    .iter()
                    .filter_map(|arm| metric_obj.get(*arm).map(|v| (*arm, v)))
                    .collect();
                if found.len() != 1 {
                    return Err(structure(&mpath, "expected exactly one metric data type"));
                }
                let (arm, body) = found[0];
                let dpath = format!("{mpath}.{arm}");
                let body_obj = object(body, &dpath, "expected an object")?;
                let points_key = "dataPoints";
                let points = array(
                    required(body_obj, points_key, &dpath)?,
                    &format!("{dpath}.{points_key}"),
                )?;
                let mut data_points = Vec::with_capacity(points.len());
                for (pi, point) in points.iter().enumerate() {
                    let ppath = format!("{dpath}.{points_key}[{pi}]");
                    let point_obj = object(point, &ppath, "expected an object")?;
                    validate_point_value(point_obj, arm, &ppath)?;
                    let attributes = parse_attributes_field(point_obj, "attributes", &ppath)?;
                    data_points.push(DataPoint { attributes });
                }
                metrics.push(Metric { name, data_points });
            }
            scopes.push(ScopeMetrics {
                scope_name,
                metrics,
            });
        }
        result.resources.push(ResourceMetrics {
            resource_attributes,
            scopes,
        });
    }
    Ok(result)
}

fn parse_attributes_field(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Vec<Attribute>, ParseError> {
    let Some(value) = obj.get(key) else {
        return Ok(Vec::new());
    };
    let values = array(value, &format!("{path}.{key}"))?;
    let mut attrs = Vec::with_capacity(values.len());
    for (i, value) in values.iter().enumerate() {
        let apath = format!("{path}.{key}[{i}]");
        let attr = object(value, &apath, "expected an object")?;
        let attr_key = required_string(attr, "key", &apath)?;
        let raw_value = required(attr, "value", &apath)?;
        let value_obj = raw_value.as_object().ok_or_else(|| {
            structure(
                &format!("{apath}.value"),
                "expected an OTLP AnyValue object",
            )
        })?;
        let known = [
            "stringValue",
            "boolValue",
            "intValue",
            "doubleValue",
            "bytesValue",
            "arrayValue",
            "kvlistValue",
        ];
        if value_obj.len() != 1 || !value_obj.keys().all(|k| known.contains(&k.as_str())) {
            return Err(structure(
                &format!("{apath}.value"),
                "expected exactly one recognized OTLP AnyValue field",
            ));
        }
        attrs.push(Attribute {
            key: attr_key,
            value: canonical_value(raw_value),
        });
    }
    Ok(attrs)
}

fn validate_point_value(
    obj: &serde_json::Map<String, Value>,
    arm: &str,
    path: &str,
) -> Result<(), ParseError> {
    if matches!(arm, "gauge" | "sum") {
        if obj.contains_key("asDouble") && obj.contains_key("asInt") {
            return Err(structure(path, "asInt and asDouble are mutually exclusive"));
        }
        if let Some(as_double) = obj.get("asDouble") {
            if !as_double.is_number()
                && as_double.as_str().is_none_or(|v| v.parse::<f64>().is_err())
            {
                return Err(structure(
                    &format!("{path}.asDouble"),
                    "expected a numeric value",
                ));
            }
        } else {
            let as_int = required(obj, "asInt", path)?;
            if !as_int.is_number() && as_int.as_str().is_none_or(|v| v.parse::<i64>().is_err()) {
                return Err(structure(
                    &format!("{path}.asInt"),
                    "expected an integer value",
                ));
            }
        }
    } else {
        let count = required(obj, "count", path)?;
        if count.as_u64().is_none() && count.as_str().is_none_or(|v| v.parse::<u64>().is_err()) {
            return Err(structure(
                &format!("{path}.count"),
                "expected a non-negative integer",
            ));
        }
    }
    Ok(())
}

fn canonical_value(value: &Value) -> String {
    // serde_json uses ordered object keys by default, making this stable across runs.
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}
fn object<'a>(
    value: &'a Value,
    path: &str,
    message: &str,
) -> Result<&'a serde_json::Map<String, Value>, ParseError> {
    value.as_object().ok_or_else(|| structure(path, message))
}
fn array<'a>(value: &'a Value, path: &str) -> Result<&'a Vec<Value>, ParseError> {
    value
        .as_array()
        .ok_or_else(|| structure(path, "expected an array"))
}
fn required<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a Value, ParseError> {
    obj.get(key)
        .ok_or_else(|| structure(&format!("{path}.{key}"), "missing required field"))
}
fn required_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<String, ParseError> {
    required(obj, key, path)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| structure(&format!("{path}.{key}"), "expected a string"))
}
fn optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Option<String>, ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.clone())),
        _ => Err(structure(&format!("{path}.{key}"), "expected a string")),
    }
}
fn structure(path: &str, message: &str) -> ParseError {
    ParseError::InvalidStructure {
        path: path.to_owned(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_otlp_json, ParseError, ParseLimits};

    #[test]
    fn fixture_is_valid_and_structure_and_size_errors_are_explicit() {
        let fixture = include_bytes!("../fixtures/high-cardinality.json");
        let parsed = parse_otlp_json(fixture, ParseLimits::default()).unwrap();
        assert_eq!(
            parsed.resources[0].scopes[0].metrics[0].data_points.len(),
            3
        );

        let malformed = br#"{"resourceMetrics":[{"scopeMetrics":[{}]}]}"#;
        assert!(matches!(
            parse_otlp_json(malformed, ParseLimits::default()),
            Err(ParseError::InvalidStructure { .. })
        ));
        assert!(matches!(
            parse_otlp_json(fixture, ParseLimits { max_bytes: 1 }),
            Err(ParseError::InputTooLarge { .. })
        ));
    }
}
