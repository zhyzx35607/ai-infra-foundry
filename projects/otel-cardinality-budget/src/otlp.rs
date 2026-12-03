//! Bounded parser for the OTLP JSON `ExportMetricsServiceRequest` shape.
//!
//! Parsing is intentionally independent of generated OTLP protobuf types so fixtures
//! can be inspected without a collector dependency.
use serde_json::Value;
use std::{error::Error, fmt};

/// Default maximum input accepted by [`parse_otlp_json`].
pub const DEFAULT_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_ANY_VALUE_DEPTH: usize = 32;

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
    let resources = optional_array(root, "resourceMetrics", "$")?;
    let mut result = MetricData::default();
    for (ri, resource_metrics) in resources.iter().enumerate() {
        let path = format!("$.resourceMetrics[{ri}]");
        let rm = object(resource_metrics, &path, "expected an object")?;
        let resource_attributes = match rm.get("resource") {
            Some(v) => {
                let resource = object(v, &format!("{path}.resource"), "expected an object")?;
                validate_optional_uint32(
                    resource,
                    "droppedAttributesCount",
                    &format!("{path}.resource"),
                )?;
                parse_attributes_field(resource, "attributes", &format!("{path}.resource"))?
            }
            None => Vec::new(),
        };
        validate_optional_string(rm, "schemaUrl", &path)?;
        let scopes_array = optional_array(rm, "scopeMetrics", &path)?;
        let mut scopes = Vec::with_capacity(scopes_array.len());
        for (si, scope_metrics) in scopes_array.iter().enumerate() {
            let spath = format!("{path}.scopeMetrics[{si}]");
            let scope = object(scope_metrics, &spath, "expected an object")?;
            let scope_name = match scope.get("scope") {
                Some(s) => {
                    let scope_obj = object(s, &format!("{spath}.scope"), "expected an object")?;
                    validate_optional_string(scope_obj, "version", &format!("{spath}.scope"))?;
                    validate_optional_uint32(
                        scope_obj,
                        "droppedAttributesCount",
                        &format!("{spath}.scope"),
                    )?;
                    // Scope attributes do not participate in the estimator's series key, but
                    // they are still part of the input schema and must be well-formed.
                    let _ =
                        parse_attributes_field(scope_obj, "attributes", &format!("{spath}.scope"))?;
                    optional_string(scope_obj, "name", &format!("{spath}.scope"))?
                }
                None => None,
            };
            validate_optional_string(scope, "schemaUrl", &spath)?;
            let metric_values = optional_array(scope, "metrics", &spath)?;
            let mut metrics = Vec::with_capacity(metric_values.len());
            for (mi, metric_value) in metric_values.iter().enumerate() {
                let mpath = format!("{spath}.metrics[{mi}]");
                let metric_obj = object(metric_value, &mpath, "expected an object")?;
                let name = required_string(metric_obj, "name", &mpath)?;
                validate_optional_string(metric_obj, "description", &mpath)?;
                validate_optional_string(metric_obj, "unit", &mpath)?;
                let _ = parse_attributes_field(metric_obj, "metadata", &mpath)?;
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
                if matches!(arm, "sum" | "histogram" | "exponentialHistogram") {
                    validate_optional_enum(
                        body_obj,
                        "aggregationTemporality",
                        &dpath,
                        &[
                            "AGGREGATION_TEMPORALITY_UNSPECIFIED",
                            "AGGREGATION_TEMPORALITY_DELTA",
                            "AGGREGATION_TEMPORALITY_CUMULATIVE",
                        ],
                    )?;
                }
                if arm == "sum" {
                    validate_optional_bool(body_obj, "isMonotonic", &dpath)?;
                }
                let points_key = "dataPoints";
                let points = optional_array(body_obj, points_key, &dpath)?;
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
    let values = match value {
        Value::Null => &[][..],
        _ => array(value, &format!("{path}.{key}"))?.as_slice(),
    };
    let mut attrs = Vec::with_capacity(values.len());
    for (i, value) in values.iter().enumerate() {
        let apath = format!("{path}.{key}[{i}]");
        let attr = object(value, &apath, "expected an object")?;
        let attr_key = required_string(attr, "key", &apath)?;
        let raw_value = required(attr, "value", &apath)?;
        validate_any_value(raw_value, &format!("{apath}.value"), 0)?;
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
    validate_optional_uint64(obj, "startTimeUnixNano", path)?;
    validate_optional_uint64(obj, "timeUnixNano", path)?;
    validate_optional_uint32(obj, "flags", path)?;
    if matches!(arm, "gauge" | "sum") {
        validate_number_data_point_value(obj, path)?;
        validate_exemplars(obj, path)?;
    } else if arm == "histogram" {
        let count = optional_uint64_or_default(obj, "count", path)?;
        validate_optional_double(obj, "sum", path)?;
        validate_optional_double(obj, "min", path)?;
        validate_optional_double(obj, "max", path)?;
        let bucket_counts = optional_array(obj, "bucketCounts", path)?;
        for (index, value) in bucket_counts.iter().enumerate() {
            parse_uint64(value).ok_or_else(|| {
                structure(
                    &format!("{path}.bucketCounts[{index}]"),
                    "expected a non-negative integer",
                )
            })?;
        }
        let bounds = optional_array(obj, "explicitBounds", path)?;
        for (index, value) in bounds.iter().enumerate() {
            parse_double(value).ok_or_else(|| {
                structure(
                    &format!("{path}.explicitBounds[{index}]"),
                    "expected a numeric value",
                )
            })?;
        }
        if (!bucket_counts.is_empty() || !bounds.is_empty())
            && bucket_counts.len() != bounds.len().saturating_add(1)
        {
            return Err(structure(
                &format!("{path}.bucketCounts"),
                "length must be one greater than explicitBounds",
            ));
        }
        let bucket_total = bucket_counts.iter().try_fold(0_u64, |total, value| {
            total.checked_add(parse_uint64(value)?)
        });
        if bucket_total != Some(count) {
            return Err(structure(
                &format!("{path}.bucketCounts"),
                "bucket counts must sum to count",
            ));
        }
        validate_exemplars(obj, path)?;
    } else if arm == "exponentialHistogram" {
        let count = optional_uint64_or_default(obj, "count", path)?;
        validate_optional_int32(obj, "scale", path)?;
        let zero_count = optional_uint64_or_default(obj, "zeroCount", path)?;
        validate_optional_double(obj, "sum", path)?;
        validate_optional_double(obj, "min", path)?;
        validate_optional_double(obj, "max", path)?;
        let positive_count = validate_buckets(obj, "positive", path)?;
        let negative_count = validate_buckets(obj, "negative", path)?;
        let total = zero_count
            .checked_add(positive_count)
            .and_then(|total| total.checked_add(negative_count));
        if total != Some(count) {
            return Err(structure(path, "zero and bucket counts must sum to count"));
        }
        validate_exemplars(obj, path)?;
    } else {
        let _ = optional_uint64_or_default(obj, "count", path)?;
        validate_optional_double(obj, "sum", path)?;
        let values = optional_array(obj, "quantileValues", path)?;
        for (index, value) in values.iter().enumerate() {
            let value_path = format!("{path}.quantileValues[{index}]");
            let quantile = object(value, &value_path, "expected an object")?;
            validate_optional_double(quantile, "quantile", &value_path)?;
            validate_optional_double(quantile, "value", &value_path)?;
        }
    }
    Ok(())
}

fn validate_number_data_point_value(
    obj: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), ParseError> {
    match (obj.get("asInt"), obj.get("asDouble")) {
        (Some(_), Some(_)) => Err(structure(path, "asInt and asDouble are mutually exclusive")),
        (Some(value), None) => {
            parse_int64(value)
                .ok_or_else(|| structure(&format!("{path}.asInt"), "expected an integer value"))?;
            Ok(())
        }
        (None, Some(value)) => {
            parse_double(value).ok_or_else(|| {
                structure(&format!("{path}.asDouble"), "expected a numeric value")
            })?;
            Ok(())
        }
        (None, None) => Err(structure(path, "expected exactly one of asInt or asDouble")),
    }
}

fn validate_any_value(value: &Value, path: &str, depth: usize) -> Result<(), ParseError> {
    if depth >= MAX_ANY_VALUE_DEPTH {
        return Err(structure(
            path,
            "AnyValue nesting exceeds the supported depth",
        ));
    }
    let value_obj = object(value, path, "expected an OTLP AnyValue object")?;
    let known = [
        "stringValue",
        "boolValue",
        "intValue",
        "doubleValue",
        "bytesValue",
        "arrayValue",
        "kvlistValue",
    ];
    if value_obj.len() != 1 || !value_obj.keys().all(|key| known.contains(&key.as_str())) {
        return Err(structure(
            path,
            "expected exactly one recognized OTLP AnyValue field",
        ));
    }
    let Some((field, payload)) = value_obj.iter().next() else {
        return Err(structure(
            path,
            "expected exactly one recognized OTLP AnyValue field",
        ));
    };
    match field.as_str() {
        "stringValue" | "bytesValue" if payload.is_string() => Ok(()),
        "boolValue" if payload.is_boolean() => Ok(()),
        "intValue" if parse_int64(payload).is_some() => Ok(()),
        "doubleValue" if parse_double(payload).is_some() => Ok(()),
        "arrayValue" => {
            let raw = payload;
            let array_obj = object(raw, &format!("{path}.arrayValue"), "expected an object")?;
            let values = optional_array(array_obj, "values", &format!("{path}.arrayValue"))?;
            for (index, element) in values.iter().enumerate() {
                validate_any_value(
                    element,
                    &format!("{path}.arrayValue.values[{index}]"),
                    depth + 1,
                )?;
            }
            Ok(())
        }
        "kvlistValue" => {
            let raw = payload;
            let list_obj = object(raw, &format!("{path}.kvlistValue"), "expected an object")?;
            let values = optional_array(list_obj, "values", &format!("{path}.kvlistValue"))?;
            for (index, element) in values.iter().enumerate() {
                let element_path = format!("{path}.kvlistValue.values[{index}]");
                let key_value = object(element, &element_path, "expected an object")?;
                required_string(key_value, "key", &element_path)?;
                let nested = required(key_value, "value", &element_path)?;
                validate_any_value(nested, &format!("{element_path}.value"), depth + 1)?;
            }
            Ok(())
        }
        _ => Err(structure(path, "AnyValue field has an invalid value type")),
    }
}

fn validate_exemplars(obj: &serde_json::Map<String, Value>, path: &str) -> Result<(), ParseError> {
    let exemplars = optional_array(obj, "exemplars", path)?;
    for (index, value) in exemplars.iter().enumerate() {
        let exemplar_path = format!("{path}.exemplars[{index}]");
        let exemplar = object(value, &exemplar_path, "expected an object")?;
        let _ = parse_attributes_field(exemplar, "filteredAttributes", &exemplar_path)?;
        validate_optional_uint64(exemplar, "timeUnixNano", &exemplar_path)?;
        validate_optional_string(exemplar, "spanId", &exemplar_path)?;
        validate_optional_string(exemplar, "traceId", &exemplar_path)?;
        validate_number_data_point_value(exemplar, &exemplar_path)?;
    }
    Ok(())
}

fn validate_buckets(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<u64, ParseError> {
    let Some(value) = obj.get(key) else {
        return Ok(0);
    };
    let bucket_path = format!("{path}.{key}");
    let buckets = object(value, &bucket_path, "expected an object")?;
    validate_optional_int32(buckets, "offset", &bucket_path)?;
    let counts = optional_array(buckets, "bucketCounts", &bucket_path)?;
    let mut total = 0_u64;
    for (index, count) in counts.iter().enumerate() {
        let count = parse_uint64(count).ok_or_else(|| {
            structure(
                &format!("{bucket_path}.bucketCounts[{index}]"),
                "expected a non-negative integer",
            )
        })?;
        total = total
            .checked_add(count)
            .ok_or_else(|| structure(&bucket_path, "bucket count total overflows uint64"))?;
    }
    Ok(total)
}

fn validate_optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    let _ = optional_string(obj, key, path)?;
    Ok(())
}

fn validate_optional_bool(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(_)) => Ok(()),
        Some(_) => Err(structure(&format!("{path}.{key}"), "expected a boolean")),
    }
}

fn validate_optional_enum(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
    variants: &[&str],
) -> Result<(), ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) if variants.contains(&value.as_str()) => Ok(()),
        Some(value) if parse_int32(value).is_some() => Ok(()),
        Some(_) => Err(structure(
            &format!("{path}.{key}"),
            "expected a recognized enum name or integer",
        )),
    }
}

fn validate_optional_uint32(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    validate_optional_number(
        obj,
        key,
        path,
        "expected an unsigned 32-bit integer",
        |value| {
            value
                .as_u64()
                .is_some_and(|parsed| parsed <= u64::from(u32::MAX))
        },
    )
}

fn validate_optional_uint64(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    validate_optional_number(obj, key, path, "expected a non-negative integer", |value| {
        parse_uint64(value).is_some()
    })
}

fn validate_optional_int32(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    validate_optional_number(
        obj,
        key,
        path,
        "expected a signed 32-bit integer",
        |value| parse_int32(value).is_some(),
    )
}

fn validate_optional_double(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<(), ParseError> {
    validate_optional_number(obj, key, path, "expected a numeric value", |value| {
        parse_double(value).is_some()
    })
}

fn validate_optional_number(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
    error: &str,
    valid: impl FnOnce(&Value) -> bool,
) -> Result<(), ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(value) if valid(value) => Ok(()),
        Some(_) => Err(structure(&format!("{path}.{key}"), error)),
    }
}

fn parse_int64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|number| number.parse().ok()))
}

fn parse_uint64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|number| number.parse().ok()))
}

fn optional_uint64_or_default(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<u64, ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(value) => parse_uint64(value)
            .ok_or_else(|| structure(&format!("{path}.{key}"), "expected a non-negative integer")),
    }
}

fn parse_int32(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|number| i32::try_from(number).ok())
}

fn parse_double(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|number| number.parse().ok()))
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
fn optional_array<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a [Value], ParseError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(value) => array(value, &format!("{path}.{key}")).map(Vec::as_slice),
    }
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
    fn fixture_is_valid_and_input_size_errors_are_explicit() {
        let fixture = include_bytes!("../fixtures/high-cardinality.json");
        let parsed = parse_otlp_json(fixture, ParseLimits::default()).unwrap();
        assert_eq!(
            parsed.resources[0].scopes[0].metrics[0].data_points.len(),
            3
        );

        assert!(matches!(
            parse_otlp_json(fixture, ParseLimits { max_bytes: 1 }),
            Err(ParseError::InputTooLarge { .. })
        ));
    }

    #[test]
    fn protobuf_json_defaults_allow_omitted_repeated_fields() {
        let parsed = parse_otlp_json(b"{}", ParseLimits::default()).unwrap();
        assert!(parsed.resources.is_empty());

        let parsed = parse_otlp_json(
            br#"{"resourceMetrics":[{"scopeMetrics":[{}]}]}"#,
            ParseLimits::default(),
        )
        .unwrap();
        assert!(parsed.resources[0].scopes[0].metrics.is_empty());
    }

    #[test]
    fn validates_number_points_nested_any_values_and_histogram_buckets() {
        let invalid_number = br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"g","gauge":{"dataPoints":[{}]}}]}]}]}"#;
        let invalid_nested_value = br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"g","gauge":{"dataPoints":[{"asDouble":1,"attributes":[{"key":"nested","value":{"arrayValue":{"values":[{"boolValue":"true"}]}}}] }]}}]}]}]}"#;
        let inconsistent_histogram = br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"h","histogram":{"dataPoints":[{"count":"2","bucketCounts":[1,0],"explicitBounds":[0.5]}]}}]}]}]}"#;

        let malformed_inputs: [&[u8]; 3] =
            [invalid_number, invalid_nested_value, inconsistent_histogram];
        for input in malformed_inputs {
            assert!(matches!(
                parse_otlp_json(input, ParseLimits::default()),
                Err(ParseError::InvalidStructure { .. })
            ));
        }
    }

    #[test]
    fn validates_resource_scope_and_metric_structure() {
        let malformed_inputs: [&[u8]; 4] = [
            br#"{"resourceMetrics":[{"resource":{"attributes":[{"key":"host","value":{"stringValue":7}}]} }]}"#,
            br#"{"resourceMetrics":[{"scopeMetrics":[{"scope":{"attributes":[{"key":"x","value":{}}]}}]}]}"#,
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":7,"gauge":{"dataPoints":[]}}]}]}]}"#,
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"m","gauge":{"dataPoints":[]},"sum":{"dataPoints":[]}}]}]}]}"#,
        ];

        for input in malformed_inputs {
            assert!(matches!(
                parse_otlp_json(input, ParseLimits::default()),
                Err(ParseError::InvalidStructure { .. })
            ));
        }
    }

    #[test]
    fn accepts_all_otlp_metric_data_types() {
        let input = br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[
            {"name":"gauge","gauge":{"dataPoints":[{"asDouble":1.5}]}},
            {"name":"sum","sum":{"aggregationTemporality":"AGGREGATION_TEMPORALITY_CUMULATIVE","isMonotonic":true,"dataPoints":[{"asInt":"1"}]}},
            {"name":"histogram","histogram":{"dataPoints":[{"count":"1","bucketCounts":["1"]}]}},
            {"name":"exponential","exponentialHistogram":{"dataPoints":[{"count":"1","positive":{"offset":0,"bucketCounts":["1"]}}]}},
            {"name":"summary","summary":{"dataPoints":[{"count":"1","quantileValues":[{"quantile":0.5,"value":2}]}]}}
        ]}]}]}"#;

        let parsed = parse_otlp_json(input, ParseLimits::default()).unwrap();
        assert_eq!(parsed.resources[0].scopes[0].metrics.len(), 5);
    }

    #[test]
    fn bounds_nested_any_value_validation_depth() {
        let mut nested_value = r#"{"stringValue":"leaf"}"#.to_owned();
        for _ in 0..33 {
            nested_value = format!(r#"{{"arrayValue":{{"values":[{nested_value}]}}}}"#);
        }
        let input = format!(
            r#"{{"resourceMetrics":[{{"resource":{{"attributes":[{{"key":"nested","value":{nested_value}}}]}},"scopeMetrics":[]}}]}}"#
        );
        assert!(matches!(
            parse_otlp_json(input.as_bytes(), ParseLimits::default()),
            Err(ParseError::InvalidStructure { .. })
        ));
    }
}
