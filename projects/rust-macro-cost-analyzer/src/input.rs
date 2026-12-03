use crate::json::{self, JsonValue};
use std::collections::HashSet;
use std::fmt;
use std::io::Read;

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CALL_SITES: usize = 50_000;
pub const MAX_EXPANSION_STATS: usize = 100_000;
pub const MAX_PACKAGES: usize = 20_000;
const MAX_STRING_BYTES: usize = 4 * 1024;
const MAX_DIAGNOSTICS: usize = 10_000;
const MAX_DURATION_US: f64 = 1.0e15;

#[derive(Debug, Clone)]
pub struct InputDocument {
    pub schema_version: u32,
    pub cargo_metadata: CargoMetadata,
    pub call_sites: Vec<CallSite>,
    pub expansion_stats: Vec<ExpansionStat>,
    pub unsupported: Vec<UnsupportedSyntax>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CargoMetadata {
    pub workspace_root: Option<String>,
    pub packages: Vec<CargoPackage>,
}

#[derive(Debug, Clone)]
pub struct CargoPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_path: String,
}

#[derive(Debug, Clone)]
pub struct CallSite {
    pub id: String,
    pub package_id: String,
    pub macro_path: String,
    pub kind: String,
    pub source_file: String,
    pub line: u32,
    pub column: u32,
    pub parent_call_site_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provenance {
    Measured,
    Estimated,
}

impl Provenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Estimated => "estimated",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExpansionStat {
    pub call_site_id: String,
    pub provenance: Provenance,
    pub expanded_tokens: Option<u64>,
    pub expanded_nodes: Option<u64>,
    pub max_expansion_depth: Option<u32>,
    pub duration_us: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct UnsupportedSyntax {
    pub code: String,
    pub message: String,
    pub source_file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Debug)]
pub enum InputError {
    Oversized { limit: usize },
    Malformed(json::JsonError),
    Invalid(String),
    Io(std::io::Error),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversized { limit } => write!(f, "input exceeds {limit} byte limit"),
            Self::Malformed(error) => write!(f, "malformed JSON input: {error}"),
            Self::Invalid(message) => write!(f, "invalid input: {message}"),
            Self::Io(error) => write!(f, "could not read input: {error}"),
        }
    }
}

impl std::error::Error for InputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Malformed(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Oversized { .. } | Self::Invalid(_) => None,
        }
    }
}

pub fn parse_document(bytes: &[u8]) -> Result<InputDocument, InputError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(InputError::Oversized {
            limit: MAX_INPUT_BYTES,
        });
    }
    let value = json::parse(bytes).map_err(InputError::Malformed)?;
    parse_root(value)
}

pub fn read_document<R: Read>(mut reader: R) -> Result<InputDocument, InputError> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(InputError::Io)?;
    parse_document(&bytes)
}

fn parse_root(value: JsonValue) -> Result<InputDocument, InputError> {
    let mut root = object(value, "root")?;
    let schema_version = required_u32(&mut root, "schema_version", "root")?;
    if schema_version != 1 {
        return Err(invalid(format!(
            "unsupported schema_version {schema_version}; expected 1"
        )));
    }
    let cargo_metadata = parse_metadata(required(&mut root, "cargo_metadata", "root")?)?;
    let call_sites = parse_call_sites(required(&mut root, "call_sites", "root")?)?;
    let expansion_stats = match root.remove("expansion_stats") {
        Some(value) => parse_expansion_stats(value)?,
        None => Vec::new(),
    };
    let unsupported = match root.remove("unsupported") {
        Some(value) => parse_unsupported(value)?,
        None => Vec::new(),
    };
    let diagnostics = match root.remove("diagnostics") {
        Some(value) => parse_string_array(value, "diagnostics", MAX_DIAGNOSTICS)?,
        None => Vec::new(),
    };
    ensure_no_unknown_fields(&root, "root")?;
    let document = InputDocument {
        schema_version,
        cargo_metadata,
        call_sites,
        expansion_stats,
        unsupported,
        diagnostics,
    };
    validate_references(&document)?;
    Ok(document)
}

fn parse_metadata(value: JsonValue) -> Result<CargoMetadata, InputError> {
    let mut metadata = object(value, "cargo_metadata")?;
    let workspace_root = optional_string(&mut metadata, "workspace_root", "cargo_metadata")?;
    let package_values = array(
        required(&mut metadata, "packages", "cargo_metadata")?,
        "cargo_metadata.packages",
    )?;
    if package_values.len() > MAX_PACKAGES {
        return Err(invalid(format!(
            "cargo_metadata.packages exceeds {MAX_PACKAGES} entries"
        )));
    }
    let mut packages = Vec::with_capacity(package_values.len());
    let mut ids = HashSet::with_capacity(package_values.len());
    for (index, value) in package_values.into_iter().enumerate() {
        let path = format!("cargo_metadata.packages[{index}]");
        let mut package = object(value, &path)?;
        let parsed = CargoPackage {
            id: required_string(&mut package, "id", &path)?,
            name: required_string(&mut package, "name", &path)?,
            version: required_string(&mut package, "version", &path)?,
            manifest_path: required_string(&mut package, "manifest_path", &path)?,
        };
        if !ids.insert(parsed.id.clone()) {
            return Err(invalid(format!("duplicate Cargo package id {}", parsed.id)));
        }
        packages.push(parsed);
    }
    if packages.is_empty() && workspace_root.is_none() {
        return Err(invalid(
            "cargo_metadata must provide packages or a workspace_root for an empty workspace",
        ));
    }
    Ok(CargoMetadata {
        workspace_root,
        packages,
    })
}

fn parse_call_sites(value: JsonValue) -> Result<Vec<CallSite>, InputError> {
    let values = array(value, "call_sites")?;
    if values.len() > MAX_CALL_SITES {
        return Err(invalid(format!(
            "call_sites exceeds {MAX_CALL_SITES} entries"
        )));
    }
    let mut sites = Vec::with_capacity(values.len());
    let mut ids = HashSet::with_capacity(values.len());
    let mut stable_locations = HashSet::with_capacity(values.len());
    for (index, value) in values.into_iter().enumerate() {
        let path = format!("call_sites[{index}]");
        let mut site = object(value, &path)?;
        let parsed = CallSite {
            id: required_string(&mut site, "id", &path)?,
            package_id: required_string(&mut site, "package_id", &path)?,
            macro_path: required_string(&mut site, "macro_path", &path)?,
            kind: required_string(&mut site, "kind", &path)?,
            source_file: required_string(&mut site, "source_file", &path)?,
            line: required_u32(&mut site, "line", &path)?,
            column: required_u32(&mut site, "column", &path)?,
            parent_call_site_id: optional_string_or_null(&mut site, "parent_call_site_id", &path)?,
        };
        if parsed.line == 0 || parsed.column == 0 {
            return Err(invalid(format!(
                "{path} requires one-based line and column"
            )));
        }
        validate_relative_source_path(&parsed.source_file, &path)?;
        if !ids.insert(parsed.id.clone()) {
            return Err(invalid(format!("duplicate call-site id {}", parsed.id)));
        }
        let location = (
            parsed.package_id.clone(),
            parsed.source_file.clone(),
            parsed.line,
            parsed.column,
            parsed.macro_path.clone(),
            parsed.kind.clone(),
        );
        if !stable_locations.insert(location) {
            return Err(invalid(format!(
                "duplicate stable call-site location in {path}"
            )));
        }
        ensure_no_unknown_fields(&site, &path)?;
        sites.push(parsed);
    }
    Ok(sites)
}

fn parse_expansion_stats(value: JsonValue) -> Result<Vec<ExpansionStat>, InputError> {
    let values = array(value, "expansion_stats")?;
    if values.len() > MAX_EXPANSION_STATS {
        return Err(invalid(format!(
            "expansion_stats exceeds {MAX_EXPANSION_STATS} entries"
        )));
    }
    let mut stats = Vec::with_capacity(values.len());
    let mut keys = HashSet::with_capacity(values.len());
    for (index, value) in values.into_iter().enumerate() {
        let path = format!("expansion_stats[{index}]");
        let mut stat = object(value, &path)?;
        let call_site_id = required_string(&mut stat, "call_site_id", &path)?;
        let provenance = match required_string(&mut stat, "provenance", &path)?.as_str() {
            "measured" => Provenance::Measured,
            "estimated" => Provenance::Estimated,
            other => {
                return Err(invalid(format!(
                    "{path}.provenance must be measured or estimated, got {other:?}"
                )))
            }
        };
        let parsed = ExpansionStat {
            call_site_id: call_site_id.clone(),
            provenance,
            expanded_tokens: optional_u64(&mut stat, "expanded_tokens", &path)?,
            expanded_nodes: optional_u64(&mut stat, "expanded_nodes", &path)?,
            max_expansion_depth: optional_u32(&mut stat, "max_expansion_depth", &path)?,
            duration_us: optional_f64(&mut stat, "duration_us", &path)?,
        };
        if parsed.expanded_tokens.is_none()
            && parsed.expanded_nodes.is_none()
            && parsed.max_expansion_depth.is_none()
            && parsed.duration_us.is_none()
        {
            return Err(invalid(format!("{path} must include at least one metric")));
        }
        if parsed.max_expansion_depth == Some(0) {
            return Err(invalid(format!(
                "{path}.max_expansion_depth must be positive when supplied"
            )));
        }
        if parsed.duration_us.is_some() && provenance == Provenance::Estimated {
            return Err(invalid(format!(
                "{path}.duration_us must have measured provenance"
            )));
        }
        if !keys.insert((call_site_id.clone(), provenance)) {
            return Err(invalid(format!(
                "duplicate {provenance:?} statistics for call site {call_site_id}"
            )));
        }
        ensure_no_unknown_fields(&stat, &path)?;
        stats.push(parsed);
    }
    Ok(stats)
}

fn parse_unsupported(value: JsonValue) -> Result<Vec<UnsupportedSyntax>, InputError> {
    let values = array(value, "unsupported")?;
    if values.len() > MAX_DIAGNOSTICS {
        return Err(invalid(format!(
            "unsupported exceeds {MAX_DIAGNOSTICS} entries"
        )));
    }
    let mut items = Vec::with_capacity(values.len());
    for (index, value) in values.into_iter().enumerate() {
        let path = format!("unsupported[{index}]");
        let mut item = object(value, &path)?;
        let source_file = optional_string(&mut item, "source_file", &path)?;
        if let Some(source) = source_file.as_deref() {
            validate_relative_source_path(source, &path)?;
        }
        let line = optional_u32(&mut item, "line", &path)?;
        let column = optional_u32(&mut item, "column", &path)?;
        if line.is_some() != column.is_some() || line == Some(0) || column == Some(0) {
            return Err(invalid(format!(
                "{path} must provide both one-based line and column values"
            )));
        }
        if line.is_some() && source_file.is_none() {
            return Err(invalid(format!(
                "{path} cannot provide a line without source_file"
            )));
        }
        items.push(UnsupportedSyntax {
            code: required_string(&mut item, "code", &path)?,
            message: required_string(&mut item, "message", &path)?,
            source_file,
            line,
            column,
        });
        ensure_no_unknown_fields(&item, &path)?;
    }
    Ok(items)
}

fn validate_relative_source_path(path: &str, context: &str) -> Result<(), InputError> {
    if path.starts_with('/')
        || path.contains('\\')
        || path.as_bytes().get(1) == Some(&b':')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid(format!(
            "{context} source_file must be a normalized relative path"
        )));
    }
    Ok(())
}

fn validate_references(document: &InputDocument) -> Result<(), InputError> {
    let package_ids: HashSet<_> = document
        .cargo_metadata
        .packages
        .iter()
        .map(|package| package.id.as_str())
        .collect();
    let site_ids: HashSet<_> = document
        .call_sites
        .iter()
        .map(|site| site.id.as_str())
        .collect();
    for site in &document.call_sites {
        if !package_ids.contains(site.package_id.as_str()) {
            return Err(invalid(format!(
                "call site {} refers to unknown Cargo package id {}",
                site.id, site.package_id
            )));
        }
        if let Some(parent_id) = site.parent_call_site_id.as_deref() {
            if !site_ids.contains(parent_id) {
                return Err(invalid(format!(
                    "call site {} refers to unknown parent call-site id {}",
                    site.id, parent_id
                )));
            }
        }
    }
    for stat in &document.expansion_stats {
        if !site_ids.contains(stat.call_site_id.as_str()) {
            return Err(invalid(format!(
                "expansion statistics refer to unknown call-site id {}",
                stat.call_site_id
            )));
        }
    }
    validate_parent_graph(&document.call_sites)
}

fn validate_parent_graph(sites: &[CallSite]) -> Result<(), InputError> {
    use std::collections::HashMap;

    let by_id: HashMap<_, _> = sites.iter().map(|site| (site.id.as_str(), site)).collect();
    let mut resolved_depths: HashMap<&str, u32> = HashMap::with_capacity(sites.len());
    for site in sites {
        if resolved_depths.contains_key(site.id.as_str()) {
            continue;
        }
        let mut chain = Vec::new();
        let mut path = HashSet::new();
        let mut current = Some(site.id.as_str());
        let mut depth = 0_u32;
        while let Some(id) = current {
            if let Some(known) = resolved_depths.get(id) {
                depth = *known;
                break;
            }
            if !path.insert(id) {
                return Err(invalid(format!(
                    "macro call-site parent cycle includes {id}"
                )));
            }
            let current_site = by_id[id];
            chain.push(id);
            current = current_site.parent_call_site_id.as_deref();
        }
        for id in chain.into_iter().rev() {
            depth = depth
                .checked_add(1)
                .ok_or_else(|| invalid("macro call-site nesting depth exceeds u32"))?;
            resolved_depths.insert(id, depth);
        }
    }
    Ok(())
}

fn ensure_no_unknown_fields(
    fields: &std::collections::BTreeMap<String, JsonValue>,
    path: &str,
) -> Result<(), InputError> {
    if let Some(field) = fields.keys().next() {
        return Err(invalid(format!(
            "{path} contains unsupported field {field:?}"
        )));
    }
    Ok(())
}

fn parse_string_array(
    value: JsonValue,
    path: &str,
    limit: usize,
) -> Result<Vec<String>, InputError> {
    let values = array(value, path)?;
    if values.len() > limit {
        return Err(invalid(format!("{path} exceeds {limit} entries")));
    }
    values
        .into_iter()
        .enumerate()
        .map(|(index, value)| string(value, &format!("{path}[{index}]")))
        .collect()
}

fn object(
    value: JsonValue,
    path: &str,
) -> Result<std::collections::BTreeMap<String, JsonValue>, InputError> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(invalid(format!("{path} must be an object"))),
    }
}

fn array(value: JsonValue, path: &str) -> Result<Vec<JsonValue>, InputError> {
    match value {
        JsonValue::Array(array) => Ok(array),
        _ => Err(invalid(format!("{path} must be an array"))),
    }
}

fn required(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<JsonValue, InputError> {
    object
        .remove(key)
        .ok_or_else(|| invalid(format!("{path}.{key} is required")))
}

fn required_string(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<String, InputError> {
    string(required(object, key, path)?, &format!("{path}.{key}"))
}

fn optional_string(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<Option<String>, InputError> {
    object
        .remove(key)
        .map(|value| string(value, &format!("{path}.{key}")))
        .transpose()
}

fn optional_string_or_null(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<Option<String>, InputError> {
    match object.remove(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) => string(value, &format!("{path}.{key}")).map(Some),
    }
}

fn string(value: JsonValue, path: &str) -> Result<String, InputError> {
    let text = match value {
        JsonValue::String(value) => value,
        _ => return Err(invalid(format!("{path} must be a string"))),
    };
    if text.is_empty() || text.len() > MAX_STRING_BYTES || text.trim() != text {
        return Err(invalid(format!(
            "{path} must be nonempty, at most {MAX_STRING_BYTES} bytes, and have no surrounding whitespace"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{path} must not contain control characters"
        )));
    }
    Ok(text)
}

fn required_u32(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<u32, InputError> {
    parse_u32(required(object, key, path)?, &format!("{path}.{key}"))
}

fn optional_u32(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<Option<u32>, InputError> {
    object
        .remove(key)
        .map(|value| parse_u32(value, &format!("{path}.{key}")))
        .transpose()
}

fn optional_u64(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<Option<u64>, InputError> {
    object
        .remove(key)
        .map(|value| parse_u64(value, &format!("{path}.{key}")))
        .transpose()
}

fn parse_u32(value: JsonValue, path: &str) -> Result<u32, InputError> {
    let number = parse_u64(value, path)?;
    u32::try_from(number).map_err(|_| invalid(format!("{path} exceeds u32")))
}

fn parse_u64(value: JsonValue, path: &str) -> Result<u64, InputError> {
    let number = match value {
        JsonValue::Number(number) => number,
        _ => return Err(invalid(format!("{path} must be an unsigned integer"))),
    };
    number
        .parse::<u64>()
        .map_err(|_| invalid(format!("{path} must be an unsigned integer")))
}

fn optional_f64(
    object: &mut std::collections::BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<Option<f64>, InputError> {
    let value = match object.remove(key) {
        Some(value) => value,
        None => return Ok(None),
    };
    let number = match value {
        JsonValue::Number(number) => number,
        _ => return Err(invalid(format!("{path}.{key} must be a number"))),
    };
    let number = number
        .parse::<f64>()
        .map_err(|_| invalid(format!("{path}.{key} must be a finite nonnegative number")))?;
    if !number.is_finite() || number < 0.0 || number > MAX_DURATION_US {
        return Err(invalid(format!(
            "{path}.{key} must be between zero and {MAX_DURATION_US} microseconds"
        )));
    }
    Ok(Some(number))
}

fn invalid(message: impl Into<String>) -> InputError {
    InputError::Invalid(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &[u8] = br#"{
      "schema_version":1,
      "cargo_metadata":{"workspace_root":"/workspace","packages":[{"id":"demo 0.1.0 (path+file:///workspace/demo)","name":"demo","version":"0.1.0","manifest_path":"/workspace/demo/Cargo.toml"}]},
      "call_sites":[{"id":"c1","package_id":"demo 0.1.0 (path+file:///workspace/demo)","macro_path":"std::vec","kind":"function_like","source_file":"src/main.rs","line":2,"column":5}],
      "expansion_stats":[{"call_site_id":"c1","provenance":"measured","expanded_tokens":12,"expanded_nodes":8,"max_expansion_depth":1,"duration_us":250.0}]
    }"#;

    #[test]
    fn parses_metadata_and_rejects_invalid_location_or_stat_provenance() {
        let parsed = parse_document(VALID).unwrap();
        assert_eq!(parsed.call_sites[0].line, 2);
        assert_eq!(parsed.expansion_stats[0].expanded_tokens, Some(12));

        let invalid_path = std::str::from_utf8(VALID)
            .unwrap()
            .replace("src/main.rs", "../main.rs");
        assert!(matches!(
            parse_document(invalid_path.as_bytes()),
            Err(InputError::Invalid(_))
        ));
        let invalid_estimate = std::str::from_utf8(VALID)
            .unwrap()
            .replace("measured", "estimated");
        assert!(matches!(
            parse_document(invalid_estimate.as_bytes()),
            Err(InputError::Invalid(_))
        ));
    }

    #[test]
    fn validates_parent_links_and_bounds_input_before_parsing() {
        let parent = std::str::from_utf8(VALID).unwrap().replace(
            "\"column\":5}",
            "\"column\":5,\"parent_call_site_id\":\"absent\"}",
        );
        assert!(matches!(
            parse_document(parent.as_bytes()),
            Err(InputError::Invalid(_))
        ));
        assert!(matches!(
            parse_document(&vec![b' '; MAX_INPUT_BYTES + 1]),
            Err(InputError::Oversized { .. })
        ));
        assert!(matches!(
            parse_document(b"{"),
            Err(InputError::Malformed(_))
        ));
    }
}
