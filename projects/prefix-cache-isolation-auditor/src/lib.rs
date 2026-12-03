use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: &str = "1.0";
pub const MAX_JSON_BYTES: usize = 1_048_576;
const MAX_DIMENSIONS: usize = 128;
const MAX_BOUNDARIES: usize = 128;
const MAX_NAMESPACES: usize = 128;
const MAX_REQUESTS: usize = 2_000;
const MAX_BOUNDARY_VALUES: usize = 64;
const MAX_ANALYSIS_WORK: u128 = 5_000_000;
const MAX_ABSOLUTE_NUMBER_EXPONENT: i64 = 1_000_000_000;
const MAX_JSON_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    fn is_scalar(&self) -> bool {
        matches!(
            self,
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_)
        )
    }

    pub fn to_json(&self) -> String {
        let mut output = String::new();
        self.write_json(&mut output);
        output
    }

    fn write_json(&self, output: &mut String) {
        match self {
            Self::Null => output.push_str("null"),
            Self::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => output.push_str(value),
            Self::String(value) => write_json_string(value, output),
            Self::Array(values) => {
                output.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        output.push(',');
                    }
                    value.write_json(output);
                }
                output.push(']');
            }
            Self::Object(values) => {
                output.push('{');
                for (index, (key, value)) in values.iter().enumerate() {
                    if index > 0 {
                        output.push(',');
                    }
                    write_json_string(key, output);
                    output.push(':');
                    value.write_json(output);
                }
                output.push('}');
            }
        }
    }
}

fn write_json_string(value: &str, output: &mut String) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character <= '\u{1f}' => {
                use std::fmt::Write as _;
                let _ = write!(output, "\\u{:04x}", character as u32);
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuditInput {
    pub schema_version: String,
    pub dimensions: Vec<Dimension>,
    pub boundaries: Vec<Boundary>,
    pub namespaces: Vec<CacheNamespace>,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dimension {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Boundary {
    pub id: String,
    pub dimension: String,
    pub severity: Severity,
    pub values: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheNamespace {
    pub id: String,
    pub identity: Vec<IdentityDimension>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IdentityDimension {
    pub dimension: String,
    pub normalization: Normalization,
    pub when: Option<Condition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Normalization {
    pub trim: bool,
    pub lowercase: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub dimension: String,
    pub equals: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: String,
    pub values: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "info" => Some(Self::Info),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    MissingIdentityDimension,
    ConditionalPartitionBypass,
    NormalizationCollision,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MissingIdentityDimension => "missing_identity_dimension",
            Self::ConditionalPartitionBypass => "conditional_partition_bypass",
            Self::NormalizationCollision => "normalization_collision",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuditReport {
    pub schema_version: String,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    pub namespace_id: String,
    pub boundary_id: String,
    pub dimension: String,
    pub message: String,
    pub evidence_paths: Vec<String>,
    pub counterexample: Counterexample,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Counterexample {
    pub left: RequestExample,
    pub right: RequestExample,
    pub cache_identity: CacheIdentityPair,
    pub synthesized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestExample {
    pub request_id: String,
    pub values: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheIdentityPair {
    pub left: BTreeMap<String, Value>,
    pub right: BTreeMap<String, Value>,
}

pub type IdentityKey = BTreeMap<String, Value>;

pub fn parse_input(bytes: &[u8]) -> Result<AuditInput, String> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(format!("JSON input exceeds {MAX_JSON_BYTES} byte limit"));
    }
    let source =
        std::str::from_utf8(bytes).map_err(|error| format!("input is not UTF-8: {error}"))?;
    let value = JsonParser::new(source).parse()?;
    let input = decode_input(&value)?;
    let issues = validate_input(&input);
    if issues.is_empty() {
        Ok(input)
    } else {
        Err(issues
            .iter()
            .map(|issue| format!("{}: {}", issue.path, issue.message))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

fn decode_input(value: &Value) -> Result<AuditInput, String> {
    let root = expect_object(value, "$")?;
    check_keys(
        root,
        &[
            "schema_version",
            "dimensions",
            "boundaries",
            "namespaces",
            "requests",
        ],
        "$",
    )?;
    let schema_version = string_field(root, "schema_version", "$")?.to_owned();
    let dimensions = array_field(root, "dimensions", "$")?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("$.dimensions[{index}]");
            let object = expect_object(value, &path)?;
            check_keys(object, &["id"], &path)?;
            Ok(Dimension {
                id: string_field(object, "id", &path)?.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let boundaries = array_field(root, "boundaries", "$")?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("$.boundaries[{index}]");
            let object = expect_object(value, &path)?;
            check_keys(object, &["id", "dimension", "severity", "values"], &path)?;
            let severity_name = string_field(object, "severity", &path)?;
            let severity = Severity::parse(severity_name).ok_or_else(|| {
                format!("{path}.severity: expected info, low, medium, high, or critical")
            })?;
            let values = array_field(object, "values", &path)?
                .iter()
                .enumerate()
                .map(|(value_index, value)| {
                    parse_scalar(value, &format!("{path}.values[{value_index}]"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Boundary {
                id: string_field(object, "id", &path)?.to_owned(),
                dimension: string_field(object, "dimension", &path)?.to_owned(),
                severity,
                values,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let namespaces = array_field(root, "namespaces", "$")?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("$.namespaces[{index}]");
            let object = expect_object(value, &path)?;
            check_keys(object, &["id", "identity"], &path)?;
            let identity = array_field(object, "identity", &path)?
                .iter()
                .enumerate()
                .map(|(entry_index, value)| {
                    let entry_path = format!("{path}.identity[{entry_index}]");
                    let entry = expect_object(value, &entry_path)?;
                    check_keys(entry, &["dimension", "normalization", "when"], &entry_path)?;
                    let normalization = entry
                        .get("normalization")
                        .map(|value| {
                            decode_normalization(value, &format!("{entry_path}.normalization"))
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let when = entry
                        .get("when")
                        .map(|value| decode_condition(value, &format!("{entry_path}.when")))
                        .transpose()?;
                    Ok(IdentityDimension {
                        dimension: string_field(entry, "dimension", &entry_path)?.to_owned(),
                        normalization,
                        when,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(CacheNamespace {
                id: string_field(object, "id", &path)?.to_owned(),
                identity,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let requests = array_field(root, "requests", "$")?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("$.requests[{index}]");
            let object = expect_object(value, &path)?;
            check_keys(object, &["id", "values"], &path)?;
            let raw_values = object_field(object, "values", &path)?;
            let values_object = expect_object(raw_values, &format!("{path}.values"))?;
            let values = values_object
                .iter()
                .map(|(dimension, value)| {
                    if !value.is_scalar() {
                        return Err(format!(
                            "{path}.values.{dimension}: expected a scalar or null"
                        ));
                    }
                    Ok((dimension.clone(), value.clone()))
                })
                .collect::<Result<BTreeMap<_, _>, String>>()?;
            Ok(Request {
                id: string_field(object, "id", &path)?.to_owned(),
                values,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(AuditInput {
        schema_version,
        dimensions,
        boundaries,
        namespaces,
        requests,
    })
}

fn decode_normalization(value: &Value, path: &str) -> Result<Normalization, String> {
    let object = expect_object(value, path)?;
    check_keys(object, &["trim", "lowercase"], path)?;
    Ok(Normalization {
        trim: boolean_field_or_default(object, "trim", path)?,
        lowercase: boolean_field_or_default(object, "lowercase", path)?,
    })
}

fn decode_condition(value: &Value, path: &str) -> Result<Condition, String> {
    let object = expect_object(value, path)?;
    check_keys(object, &["dimension", "equals"], path)?;
    let equals = object_field(object, "equals", path)?;
    if !equals.is_scalar() || equals.is_null() {
        return Err(format!("{path}.equals: expected a non-null scalar"));
    }
    Ok(Condition {
        dimension: string_field(object, "dimension", path)?.to_owned(),
        equals: equals.clone(),
    })
}

fn parse_scalar(value: &Value, path: &str) -> Result<Value, String> {
    if value.is_scalar() && !value.is_null() {
        Ok(value.clone())
    } else {
        Err(format!("{path}: expected a non-null scalar"))
    }
}

fn expect_object<'a>(value: &'a Value, path: &str) -> Result<&'a BTreeMap<String, Value>, String> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(format!("{path}: expected an object")),
    }
}

fn object_field<'a>(
    object: &'a BTreeMap<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("{path}.{key}: required field is missing"))
}

fn string_field<'a>(
    object: &'a BTreeMap<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a str, String> {
    object_field(object, key, path)?
        .as_str()
        .ok_or_else(|| format!("{path}.{key}: expected a string"))
}

fn array_field<'a>(
    object: &'a BTreeMap<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a [Value], String> {
    match object_field(object, key, path)? {
        Value::Array(values) => Ok(values),
        _ => Err(format!("{path}.{key}: expected an array")),
    }
}

fn boolean_field_or_default(
    object: &BTreeMap<String, Value>,
    key: &str,
    path: &str,
) -> Result<bool, String> {
    match object.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{path}.{key}: expected a boolean")),
    }
}

fn check_keys(
    object: &BTreeMap<String, Value>,
    allowed: &[&str],
    path: &str,
) -> Result<(), String> {
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Err(format!("{path}.{key}: unknown field"))
    } else {
        Ok(())
    }
}

pub fn validate_input(input: &AuditInput) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if input.schema_version != SCHEMA_VERSION {
        issue(
            &mut issues,
            "$.schema_version",
            format!("unsupported schema version; expected {SCHEMA_VERSION}"),
        );
    }
    if input.dimensions.is_empty() || input.dimensions.len() > MAX_DIMENSIONS {
        issue(
            &mut issues,
            "$.dimensions",
            format!("must contain 1 to {MAX_DIMENSIONS} dimensions"),
        );
    }
    if input.boundaries.is_empty() || input.boundaries.len() > MAX_BOUNDARIES {
        issue(
            &mut issues,
            "$.boundaries",
            format!("must contain 1 to {MAX_BOUNDARIES} boundaries"),
        );
    }
    if input.namespaces.is_empty() || input.namespaces.len() > MAX_NAMESPACES {
        issue(
            &mut issues,
            "$.namespaces",
            format!("must contain 1 to {MAX_NAMESPACES} namespaces"),
        );
    }
    if input.requests.is_empty() || input.requests.len() > MAX_REQUESTS {
        issue(
            &mut issues,
            "$.requests",
            format!("must contain 1 to {MAX_REQUESTS} request templates"),
        );
    }

    let dimension_ids = unique_ids(
        input
            .dimensions
            .iter()
            .map(|dimension| dimension.id.as_str()),
        "$.dimensions",
        &mut issues,
    );
    for (index, dimension) in input.dimensions.iter().enumerate() {
        validate_id(
            &dimension.id,
            &format!("$.dimensions[{index}].id"),
            &mut issues,
        );
    }

    unique_ids(
        input.boundaries.iter().map(|boundary| boundary.id.as_str()),
        "$.boundaries",
        &mut issues,
    );
    for (index, boundary) in input.boundaries.iter().enumerate() {
        let path = format!("$.boundaries[{index}]");
        validate_id(&boundary.id, &format!("{path}.id"), &mut issues);
        if !dimension_ids.contains(boundary.dimension.as_str()) {
            issue(
                &mut issues,
                format!("{path}.dimension"),
                "references an unknown dimension",
            );
        }
        if boundary.values.len() < 2 {
            issue(
                &mut issues,
                format!("{path}.values"),
                "must contain at least two distinct scalar values",
            );
        }
        if boundary.values.len() > MAX_BOUNDARY_VALUES {
            issue(
                &mut issues,
                format!("{path}.values"),
                format!("must contain at most {MAX_BOUNDARY_VALUES} values"),
            );
        }
        let mut values = BTreeSet::new();
        for (value_index, value) in boundary.values.iter().enumerate() {
            if value.is_null() || !value.is_scalar() {
                issue(
                    &mut issues,
                    format!("{path}.values[{value_index}]"),
                    "must be a non-null scalar",
                );
            }
            if !values.insert(value.clone()) {
                issue(
                    &mut issues,
                    format!("{path}.values[{value_index}]"),
                    "duplicates an earlier boundary value",
                );
            }
        }
    }

    let mut namespace_dimensions = Vec::with_capacity(input.namespaces.len());
    unique_ids(
        input
            .namespaces
            .iter()
            .map(|namespace| namespace.id.as_str()),
        "$.namespaces",
        &mut issues,
    );
    for (index, namespace) in input.namespaces.iter().enumerate() {
        let path = format!("$.namespaces[{index}]");
        validate_id(&namespace.id, &format!("{path}.id"), &mut issues);
        let mut entries = BTreeMap::new();
        for (entry_index, entry) in namespace.identity.iter().enumerate() {
            let entry_path = format!("{path}.identity[{entry_index}]");
            if !dimension_ids.contains(entry.dimension.as_str()) {
                issue(
                    &mut issues,
                    format!("{entry_path}.dimension"),
                    "references an unknown dimension",
                );
            }
            if entries.insert(entry.dimension.as_str(), entry).is_some() {
                issue(
                    &mut issues,
                    format!("{entry_path}.dimension"),
                    "dimension appears more than once in this identity",
                );
            }
            if let Some(condition) = &entry.when {
                if !dimension_ids.contains(condition.dimension.as_str()) {
                    issue(
                        &mut issues,
                        format!("{entry_path}.when.dimension"),
                        "references an unknown dimension",
                    );
                }
                if !condition.equals.is_scalar() || condition.equals.is_null() {
                    issue(
                        &mut issues,
                        format!("{entry_path}.when.equals"),
                        "must be a non-null scalar value",
                    );
                }
            }
        }
        namespace_dimensions.push(entries);
    }

    unique_ids(
        input.requests.iter().map(|request| request.id.as_str()),
        "$.requests",
        &mut issues,
    );
    for (index, request) in input.requests.iter().enumerate() {
        let path = format!("$.requests[{index}]");
        validate_id(&request.id, &format!("{path}.id"), &mut issues);
        for dimension in &input.dimensions {
            let value_path = format!("{path}.values.{}", dimension.id);
            match request.values.get(&dimension.id) {
                Some(value) if value.is_scalar() => {}
                Some(_) => issue(&mut issues, value_path, "must be a scalar value or null"),
                None => issue(
                    &mut issues,
                    value_path,
                    "value is required; use null when unavailable",
                ),
            }
        }
        for dimension in request.values.keys() {
            if !dimension_ids.contains(dimension.as_str()) {
                issue(
                    &mut issues,
                    format!("{path}.values.{dimension}"),
                    "references an unknown dimension",
                );
            }
        }
        for boundary in &input.boundaries {
            if let Some(value) = request.values.get(&boundary.dimension) {
                if !boundary.values.contains(value) {
                    issue(
                        &mut issues,
                        format!("{path}.values.{}", boundary.dimension),
                        "is outside the configured boundary values",
                    );
                }
            }
        }
        for (namespace_index, entries) in namespace_dimensions.iter().enumerate() {
            for (dimension, entry) in entries {
                if (entry.normalization.trim || entry.normalization.lowercase)
                    && request
                        .values
                        .get(*dimension)
                        .is_some_and(|value| !value.is_string())
                {
                    issue(
                        &mut issues,
                        format!("{path}.values.{dimension}"),
                        format!("must be a string for normalization in $.namespaces[{namespace_index}].identity"),
                    );
                }
            }
        }
    }

    let namespace_identity_width = input
        .namespaces
        .iter()
        .map(|namespace| namespace.identity.len().max(1) as u128)
        .sum::<u128>();
    let concrete_identity_width = input
        .namespaces
        .iter()
        .map(|namespace| namespace.identity.len() as u128)
        .sum::<u128>();
    let boundary_value_pairs = input
        .boundaries
        .iter()
        .map(|boundary| {
            let count = boundary.values.len() as u128;
            count.saturating_mul(count.saturating_sub(1)) / 2
        })
        .sum::<u128>();
    let request_count = input.requests.len() as u128;
    let estimated_work = request_count
        .saturating_mul(concrete_identity_width)
        .saturating_add(
            request_count
                .saturating_mul(boundary_value_pairs)
                .saturating_mul(namespace_identity_width)
                .saturating_mul(2),
        );
    if estimated_work > MAX_ANALYSIS_WORK {
        issue(
            &mut issues,
            "$.namespaces",
            format!("estimated analysis work exceeds {MAX_ANALYSIS_WORK} dimension operations"),
        );
    }

    issues.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.message.cmp(&right.message))
    });
    issues
}

pub fn analyze(input: &AuditInput) -> AuditReport {
    let issues = validate_input(input);
    if !issues.is_empty() {
        return AuditReport {
            schema_version: input.schema_version.clone(),
            findings: Vec::new(),
        };
    }

    let mut namespace_order: Vec<usize> = (0..input.namespaces.len()).collect();
    namespace_order
        .sort_by(|left, right| input.namespaces[*left].id.cmp(&input.namespaces[*right].id));
    let mut boundary_order: Vec<usize> = (0..input.boundaries.len()).collect();
    boundary_order
        .sort_by(|left, right| input.boundaries[*left].id.cmp(&input.boundaries[*right].id));
    let mut request_order: Vec<usize> = (0..input.requests.len()).collect();
    request_order.sort_by(|left, right| input.requests[*left].id.cmp(&input.requests[*right].id));

    let mut findings = Vec::new();
    for namespace_index in namespace_order {
        let namespace = &input.namespaces[namespace_index];
        let identities = request_order
            .iter()
            .map(|&request_index| {
                (
                    request_index,
                    identity_for(namespace, &input.requests[request_index]),
                )
            })
            .collect::<BTreeMap<_, _>>();
        for &boundary_index in &boundary_order {
            let boundary = &input.boundaries[boundary_index];
            let mut witnesses =
                actual_counterexamples(input, namespace, boundary, &request_order, &identities);
            for (rule, candidate) in
                synthesized_counterexamples(input, boundary, &request_order, namespace)
            {
                witnesses.entry(rule).or_insert(candidate);
            }
            for (rule, candidate) in witnesses {
                findings.push(Finding {
                    rule,
                    severity: boundary.severity,
                    namespace_id: namespace.id.clone(),
                    boundary_id: boundary.id.clone(),
                    dimension: boundary.dimension.clone(),
                    message: finding_message(rule, namespace, boundary, &candidate),
                    evidence_paths: evidence_paths(
                        input,
                        namespace_index,
                        boundary_index,
                        rule,
                        &candidate,
                    ),
                    counterexample: candidate,
                });
            }
        }
    }
    findings.sort_by(|left, right| {
        left.namespace_id
            .cmp(&right.namespace_id)
            .then(left.boundary_id.cmp(&right.boundary_id))
            .then(left.rule.cmp(&right.rule))
            .then(
                left.counterexample
                    .left
                    .request_id
                    .cmp(&right.counterexample.left.request_id),
            )
            .then(
                left.counterexample
                    .right
                    .request_id
                    .cmp(&right.counterexample.right.request_id),
            )
    });
    AuditReport {
        schema_version: input.schema_version.clone(),
        findings,
    }
}

pub fn identity_for(namespace: &CacheNamespace, request: &Request) -> IdentityKey {
    let mut key = BTreeMap::new();
    for entry in &namespace.identity {
        if !condition_matches(entry.when.as_ref(), &request.values) {
            continue;
        }
        if let Some(value) = request.values.get(&entry.dimension) {
            key.insert(
                entry.dimension.clone(),
                normalize(value, &entry.normalization),
            );
        }
    }
    key
}

fn actual_counterexamples(
    input: &AuditInput,
    namespace: &CacheNamespace,
    boundary: &Boundary,
    request_order: &[usize],
    identities: &BTreeMap<usize, IdentityKey>,
) -> BTreeMap<Rule, Counterexample> {
    let mut groups: BTreeMap<IdentityKey, Vec<usize>> = BTreeMap::new();
    for &request_index in request_order {
        let request = &input.requests[request_index];
        if boundary.values.contains(
            request
                .values
                .get(&boundary.dimension)
                .unwrap_or(&Value::Null),
        ) {
            groups
                .entry(identities[&request_index].clone())
                .or_default()
                .push(request_index);
        }
    }
    let mut witnesses = BTreeMap::new();
    for group in groups.values() {
        if let Some((left_index, right_index)) =
            first_distinct_boundary_pair(input, boundary, group)
        {
            let candidate = make_counterexample(
                input,
                left_index,
                right_index,
                identities[&left_index].clone(),
                identities[&right_index].clone(),
                false,
            );
            let rule = classify(
                namespace,
                boundary,
                &candidate.cache_identity.left,
                &candidate.cache_identity.right,
            );
            witnesses.entry(rule).or_insert(candidate);
        }
    }
    witnesses
}

fn first_distinct_boundary_pair(
    input: &AuditInput,
    boundary: &Boundary,
    group: &[usize],
) -> Option<(usize, usize)> {
    let first = *group.first()?;
    let first_value = input.requests[first].values.get(&boundary.dimension)?;
    group.iter().copied().skip(1).find_map(|candidate| {
        (input.requests[candidate].values.get(&boundary.dimension) != Some(first_value))
            .then_some((first, candidate))
    })
}

fn synthesized_counterexamples(
    input: &AuditInput,
    boundary: &Boundary,
    request_order: &[usize],
    namespace: &CacheNamespace,
) -> BTreeMap<Rule, Counterexample> {
    let mut boundary_values = boundary.values.clone();
    boundary_values.sort_by_key(Value::to_json);
    let mut witnesses = BTreeMap::new();
    for left_value_index in 0..boundary_values.len() {
        for right_value_index in left_value_index + 1..boundary_values.len() {
            let left_value = &boundary_values[left_value_index];
            let right_value = &boundary_values[right_value_index];
            for &template_index in request_order {
                let template = &input.requests[template_index];
                let mut left = template.values.clone();
                let mut right = template.values.clone();
                left.insert(boundary.dimension.clone(), left_value.clone());
                right.insert(boundary.dimension.clone(), right_value.clone());
                let left_request = Request {
                    id: synthesized_id(&template.id, &boundary.dimension, left_value),
                    values: left,
                };
                let right_request = Request {
                    id: synthesized_id(&template.id, &boundary.dimension, right_value),
                    values: right,
                };
                let left_identity = identity_for(namespace, &left_request);
                let right_identity = identity_for(namespace, &right_request);
                if left_identity == right_identity {
                    let candidate = Counterexample {
                        left: RequestExample {
                            request_id: left_request.id,
                            values: left_request.values,
                        },
                        right: RequestExample {
                            request_id: right_request.id,
                            values: right_request.values,
                        },
                        cache_identity: CacheIdentityPair {
                            left: left_identity,
                            right: right_identity,
                        },
                        synthesized: true,
                    };
                    let rule = classify(
                        namespace,
                        boundary,
                        &candidate.cache_identity.left,
                        &candidate.cache_identity.right,
                    );
                    witnesses.entry(rule).or_insert(candidate);
                }
            }
        }
    }
    witnesses
}

fn make_counterexample(
    input: &AuditInput,
    left_index: usize,
    right_index: usize,
    left_identity: IdentityKey,
    right_identity: IdentityKey,
    synthesized: bool,
) -> Counterexample {
    let left = &input.requests[left_index];
    let right = &input.requests[right_index];
    Counterexample {
        left: RequestExample {
            request_id: left.id.clone(),
            values: left.values.clone(),
        },
        right: RequestExample {
            request_id: right.id.clone(),
            values: right.values.clone(),
        },
        cache_identity: CacheIdentityPair {
            left: left_identity,
            right: right_identity,
        },
        synthesized,
    }
}

fn classify(
    namespace: &CacheNamespace,
    boundary: &Boundary,
    left: &IdentityKey,
    right: &IdentityKey,
) -> Rule {
    if !namespace
        .identity
        .iter()
        .any(|entry| entry.dimension == boundary.dimension)
    {
        return Rule::MissingIdentityDimension;
    }
    if !left.contains_key(&boundary.dimension) && !right.contains_key(&boundary.dimension) {
        return Rule::ConditionalPartitionBypass;
    }
    Rule::NormalizationCollision
}

fn finding_message(
    rule: Rule,
    namespace: &CacheNamespace,
    boundary: &Boundary,
    pair: &Counterexample,
) -> String {
    let left = pair
        .left
        .values
        .get(&boundary.dimension)
        .unwrap_or(&Value::Null)
        .to_json();
    let right = pair
        .right
        .values
        .get(&boundary.dimension)
        .unwrap_or(&Value::Null)
        .to_json();
    match rule {
        Rule::MissingIdentityDimension => format!(
            "namespace '{}' can reuse an entry across boundary '{}' because '{}' is absent from cache identity ({left} aliases {right})",
            namespace.id, boundary.id, boundary.dimension
        ),
        Rule::ConditionalPartitionBypass => format!(
            "namespace '{}' omits '{}' for both requests under its condition, allowing boundary '{}' values {left} and {right} to share an entry",
            namespace.id, boundary.dimension, boundary.id
        ),
        Rule::NormalizationCollision => format!(
            "namespace '{}' normalizes distinct boundary '{}' values {left} and {right} to the same cache identity",
            namespace.id, boundary.id
        ),
    }
}

fn evidence_paths(
    input: &AuditInput,
    namespace_index: usize,
    boundary_index: usize,
    rule: Rule,
    pair: &Counterexample,
) -> Vec<String> {
    let namespace = &input.namespaces[namespace_index];
    let boundary = &input.boundaries[boundary_index];
    let policy_path = namespace
        .identity
        .iter()
        .position(|entry| entry.dimension == boundary.dimension)
        .map(|entry_index| match rule {
            Rule::ConditionalPartitionBypass => {
                format!("$.namespaces[{namespace_index}].identity[{entry_index}].when")
            }
            Rule::NormalizationCollision => {
                format!("$.namespaces[{namespace_index}].identity[{entry_index}].normalization")
            }
            Rule::MissingIdentityDimension => {
                format!("$.namespaces[{namespace_index}].identity")
            }
        })
        .unwrap_or_else(|| format!("$.namespaces[{namespace_index}].identity"));
    let mut paths = vec![policy_path, format!("$.boundaries[{boundary_index}]")];
    for request_id in [&pair.left.request_id, &pair.right.request_id] {
        if let Some((index, _)) = input
            .requests
            .iter()
            .enumerate()
            .find(|(_, request)| &request.id == request_id)
        {
            paths.push(format!("$.requests[{index}]"));
        } else {
            let template_id = request_id.split("::").next().unwrap_or(request_id);
            if let Some((index, _)) = input
                .requests
                .iter()
                .enumerate()
                .find(|(_, request)| request.id == template_id)
            {
                paths.push(format!("$.requests[{index}]"));
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn condition_matches(condition: Option<&Condition>, values: &BTreeMap<String, Value>) -> bool {
    condition.is_none_or(|condition| values.get(&condition.dimension) == Some(&condition.equals))
}

fn normalize(value: &Value, normalization: &Normalization) -> Value {
    let Some(source) = value.as_str() else {
        return value.clone();
    };
    let trimmed;
    let source = if normalization.trim {
        trimmed = source.trim();
        trimmed
    } else {
        source
    };
    let normalized = if normalization.lowercase {
        source.to_lowercase()
    } else {
        source.to_owned()
    };
    Value::String(normalized)
}

fn synthesized_id(template_id: &str, dimension: &str, value: &Value) -> String {
    format!("{template_id}::{dimension}={}", value.to_json())
}

fn validate_id(id: &str, path: &str, issues: &mut Vec<ValidationIssue>) {
    let mut characters = id.chars();
    let valid = id.len() <= 128
        && characters
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && id.trim() == id
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        });
    if !valid {
        issue(
            issues,
            path,
            "must start with an ASCII letter and contain at most 128 ASCII letters, digits, _, -, or . characters",
        );
    }
}

fn unique_ids<'a>(
    ids: impl Iterator<Item = &'a str>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> BTreeSet<&'a str> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            issue(issues, path, format!("duplicate id '{id}'"));
        }
    }
    seen
}

fn issue(issues: &mut Vec<ValidationIssue>, path: impl Into<String>, message: impl Into<String>) {
    issues.push(ValidationIssue {
        path: path.into(),
        message: message.into(),
    });
}

pub fn render_report(report: &AuditReport, fail_on: Severity) -> String {
    let failed = report
        .findings
        .iter()
        .any(|finding| finding.severity >= fail_on);
    let highest_severity = report
        .findings
        .iter()
        .map(|finding| finding.severity)
        .max()
        .map(|severity| Value::String(severity.as_str().to_owned()))
        .unwrap_or(Value::Null);
    let findings = report.findings.iter().map(finding_value).collect();
    object([
        (
            "schema_version",
            Value::String(report.schema_version.clone()),
        ),
        ("findings", Value::Array(findings)),
        (
            "summary",
            object([
                (
                    "finding_count",
                    Value::Number(report.findings.len().to_string()),
                ),
                ("highest_severity", highest_severity),
                ("fail_on", Value::String(fail_on.as_str().to_owned())),
                ("failed", Value::Bool(failed)),
            ]),
        ),
    ])
    .to_json()
}

fn finding_value(finding: &Finding) -> Value {
    object([
        ("rule", Value::String(finding.rule.as_str().to_owned())),
        (
            "severity",
            Value::String(finding.severity.as_str().to_owned()),
        ),
        ("namespace_id", Value::String(finding.namespace_id.clone())),
        ("boundary_id", Value::String(finding.boundary_id.clone())),
        ("dimension", Value::String(finding.dimension.clone())),
        ("message", Value::String(finding.message.clone())),
        (
            "evidence_paths",
            Value::Array(
                finding
                    .evidence_paths
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        ),
        (
            "counterexample",
            counterexample_value(&finding.counterexample),
        ),
    ])
}

fn counterexample_value(counterexample: &Counterexample) -> Value {
    object([
        ("left", request_example_value(&counterexample.left)),
        ("right", request_example_value(&counterexample.right)),
        (
            "cache_identity",
            object([
                (
                    "left",
                    Value::Object(counterexample.cache_identity.left.clone()),
                ),
                (
                    "right",
                    Value::Object(counterexample.cache_identity.right.clone()),
                ),
            ]),
        ),
        ("synthesized", Value::Bool(counterexample.synthesized)),
    ])
}

fn request_example_value(request: &RequestExample) -> Value {
    object([
        ("request_id", Value::String(request.request_id.clone())),
        ("values", Value::Object(request.values.clone())),
    ])
}

fn object<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Object(
        values
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

struct JsonParser<'a> {
    source: &'a str,
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            position: 0,
        }
    }

    fn parse(mut self) -> Result<Value, String> {
        self.skip_whitespace();
        let value = self.parse_value(0)?;
        self.skip_whitespace();
        if self.position != self.source.len() {
            return self.error("unexpected trailing data");
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_JSON_DEPTH {
            return self.error("JSON nesting exceeds depth limit");
        }
        self.skip_whitespace();
        match self.peek_byte() {
            Some(b'n') => {
                self.expect_literal("null")?;
                Ok(Value::Null)
            }
            Some(b't') => {
                self.expect_literal("true")?;
                Ok(Value::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal("false")?;
                Ok(Value::Bool(false))
            }
            Some(b'"') => self.parse_string().map(Value::String),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(Value::Number),
            _ => self.error("expected a JSON value"),
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<Value, String> {
        self.position += 1;
        self.skip_whitespace();
        let mut values = Vec::new();
        if self.consume_byte(b']') {
            return Ok(Value::Array(values));
        }
        loop {
            values.push(self.parse_value(depth)?);
            self.skip_whitespace();
            if self.consume_byte(b']') {
                break;
            }
            if !self.consume_byte(b',') {
                return self.error("expected ',' or ']' in array");
            }
        }
        Ok(Value::Array(values))
    }

    fn parse_object(&mut self, depth: usize) -> Result<Value, String> {
        self.position += 1;
        self.skip_whitespace();
        let mut values = BTreeMap::new();
        if self.consume_byte(b'}') {
            return Ok(Value::Object(values));
        }
        loop {
            self.skip_whitespace();
            if self.peek_byte() != Some(b'"') {
                return self.error("expected a string key in object");
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if !self.consume_byte(b':') {
                return self.error("expected ':' after object key");
            }
            let value = self.parse_value(depth)?;
            if values.insert(key, value).is_some() {
                return self.error("duplicate object key");
            }
            self.skip_whitespace();
            if self.consume_byte(b'}') {
                break;
            }
            if !self.consume_byte(b',') {
                return self.error("expected ',' or '}' in object");
            }
        }
        Ok(Value::Object(values))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.position += 1;
        let mut output = String::new();
        loop {
            let Some(byte) = self.peek_byte() else {
                return self.error("unterminated string");
            };
            match byte {
                b'"' => {
                    self.position += 1;
                    return Ok(output);
                }
                b'\\' => {
                    self.position += 1;
                    let Some(escaped) = self.peek_byte() else {
                        return self.error("unterminated escape sequence");
                    };
                    self.position += 1;
                    match escaped {
                        b'"' => output.push('"'),
                        b'\\' => output.push('\\'),
                        b'/' => output.push('/'),
                        b'b' => output.push('\u{08}'),
                        b'f' => output.push('\u{0c}'),
                        b'n' => output.push('\n'),
                        b'r' => output.push('\r'),
                        b't' => output.push('\t'),
                        b'u' => output.push(self.parse_unicode_escape()?),
                        _ => return self.error("invalid string escape"),
                    }
                }
                0x00..=0x1f => return self.error("unescaped control character in string"),
                0x20..=0x7f => {
                    output.push(byte as char);
                    self.position += 1;
                }
                _ => {
                    let character = self.source[self.position..]
                        .chars()
                        .next()
                        .ok_or_else(|| self.error_message("invalid UTF-8 string"))?;
                    output.push(character);
                    self.position += character.len_utf8();
                }
            }
        }
    }

    fn parse_unicode_escape(&mut self) -> Result<char, String> {
        let first = self.parse_hex_quad()?;
        let codepoint = if (0xd800..=0xdbff).contains(&first) {
            if !self.consume_byte(b'\\') || !self.consume_byte(b'u') {
                return self.error("high surrogate without a low surrogate");
            }
            let second = self.parse_hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return self.error("invalid low surrogate");
            }
            0x10000 + (((first as u32 - 0xd800) << 10) | (second as u32 - 0xdc00))
        } else if (0xdc00..=0xdfff).contains(&first) {
            return self.error("unexpected low surrogate");
        } else {
            first as u32
        };
        char::from_u32(codepoint).ok_or_else(|| self.error_message("invalid Unicode escape"))
    }

    fn parse_hex_quad(&mut self) -> Result<u16, String> {
        let mut value = 0u16;
        for _ in 0..4 {
            let Some(byte) = self.peek_byte() else {
                return self.error("incomplete Unicode escape");
            };
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return self.error("invalid Unicode escape"),
            };
            self.position += 1;
            value = (value << 4) | u16::from(digit);
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.position;
        self.consume_byte(b'-');
        match self.peek_byte() {
            Some(b'0') => {
                self.position += 1;
                if matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                    return self.error("leading zero in number");
                }
            }
            Some(b'1'..=b'9') => {
                self.position += 1;
                while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                    self.position += 1;
                }
            }
            _ => return self.error("invalid number integer part"),
        }
        if self.consume_byte(b'.') {
            if !matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                return self.error("fraction requires a digit");
            }
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if !matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                return self.error("exponent requires a digit");
            }
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        canonical_number(&self.source[start..self.position])
            .map_err(|message| self.error_message(&message))
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), String> {
        if self.source[self.position..].starts_with(literal) {
            self.position += literal.len();
            Ok(())
        } else {
            self.error("invalid literal")
        }
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek_byte(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.position += 1;
        }
    }

    fn consume_byte(&mut self, byte: u8) -> bool {
        if self.peek_byte() == Some(byte) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.position).copied()
    }

    fn error<T>(&self, message: &str) -> Result<T, String> {
        Err(self.error_message(message))
    }

    fn error_message(&self, message: &str) -> String {
        format!("invalid JSON at byte {}: {message}", self.position)
    }
}

fn canonical_number(source: &str) -> Result<String, String> {
    let exponent_marker = source.find(['e', 'E']);
    let (mantissa, exponent) = match exponent_marker {
        Some(index) => {
            let exponent = source[index + 1..]
                .parse::<i64>()
                .map_err(|_| "numeric exponent is outside the supported range".to_owned())?;
            if exponent.unsigned_abs() > MAX_ABSOLUTE_NUMBER_EXPONENT as u64 {
                return Err("numeric exponent is outside the supported range".to_owned());
            }
            (&source[..index], exponent)
        }
        None => (source, 0),
    };
    let (negative, unsigned) = match mantissa.strip_prefix('-') {
        Some(unsigned) => (true, unsigned),
        None => (false, mantissa),
    };
    let fraction_length = unsigned
        .find('.')
        .map_or(0, |point| unsigned.len().saturating_sub(point + 1));
    let mut digits = unsigned.replace('.', "");
    let first_nonzero = digits.find(|digit| digit != '0');
    let Some(first_nonzero) = first_nonzero else {
        return Ok("0e0".to_owned());
    };
    digits.drain(..first_nonzero);
    let trailing_zeroes = digits
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'0')
        .count();
    digits.truncate(digits.len() - trailing_zeroes);
    let decimal_exponent = exponent
        .saturating_sub(fraction_length as i64)
        .saturating_add(trailing_zeroes as i64);
    Ok(format!(
        "{}{}e{}",
        if negative { "-" } else { "" },
        digits,
        decimal_exponent
    ))
}
