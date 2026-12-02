use serde_json::Value;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathError {
    Invalid(String),
    Limit(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) | Self::Limit(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for PathError {}

#[derive(Clone, Copy, Debug)]
pub struct PathLimits {
    pub max_depth: usize,
    pub max_token_bytes: usize,
    pub max_paths: usize,
}

impl Default for PathLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_token_bytes: 4096,
            max_paths: 128,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Segment {
    Key(String),
    Index(usize),
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonPath {
    pub source: String,
    pub segments: Vec<Segment>,
}

impl JsonPath {
    pub fn extract<'a>(&self, value: &'a Value) -> Vec<&'a Value> {
        extract_scalars(self, value)
            .into_iter()
            .map(|(_, value)| value)
            .collect()
    }
}

/// Parse a bounded subset of JSONPath: `$`, dotted keys, quoted bracket keys,
/// array indexes, and single-level wildcard segments.
pub fn parse_paths<I, S>(paths: I, limits: PathLimits) -> Result<Vec<JsonPath>, PathError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = Vec::new();
    for source in paths {
        if parsed.len() >= limits.max_paths {
            return Err(PathError::Limit("indexed path limit exceeded".into()));
        }
        let source = source.as_ref();
        if source.len() > limits.max_token_bytes {
            return Err(PathError::Limit("path token size limit exceeded".into()));
        }
        let segments = parse_one(source, limits)?;
        parsed.push(JsonPath {
            source: source.to_owned(),
            segments,
        });
    }
    if parsed.is_empty() {
        return Err(PathError::Invalid("at least one path is required".into()));
    }
    Ok(parsed)
}

fn parse_one(source: &str, limits: PathLimits) -> Result<Vec<Segment>, PathError> {
    let bytes = source.as_bytes();
    if bytes.first() != Some(&b'$') {
        return Err(PathError::Invalid(format!(
            "path must start with $: {source}"
        )));
    }
    let mut result = Vec::new();
    let mut cursor = 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'.' => {
                cursor += 1;
                if bytes.get(cursor) == Some(&b'*') {
                    result.push(Segment::Any);
                    cursor += 1;
                } else {
                    let start = cursor;
                    while cursor < bytes.len() && is_key_byte(bytes[cursor]) {
                        cursor += 1;
                    }
                    if start == cursor {
                        return Err(PathError::Invalid(format!("empty dotted key in {source}")));
                    }
                    result.push(Segment::Key(source[start..cursor].to_owned()));
                }
            }
            b'[' => {
                cursor += 1;
                let Some(&first) = bytes.get(cursor) else {
                    return Err(PathError::Invalid(format!("unclosed bracket in {source}")));
                };
                if first == b'*' && bytes.get(cursor + 1) == Some(&b']') {
                    result.push(Segment::Any);
                    cursor += 2;
                } else if first == b'\'' || first == b'"' {
                    let quote = first;
                    cursor += 1;
                    let start = cursor;
                    while cursor < bytes.len() && bytes[cursor] != quote {
                        if bytes[cursor] == b'\\' {
                            return Err(PathError::Invalid(
                                "escaped bracket keys are unsupported".into(),
                            ));
                        }
                        cursor += 1;
                    }
                    if cursor == bytes.len() || bytes.get(cursor + 1) != Some(&b']') {
                        return Err(PathError::Invalid(format!(
                            "invalid quoted key in {source}"
                        )));
                    }
                    if cursor == start {
                        return Err(PathError::Invalid(
                            "empty bracket key is unsupported".into(),
                        ));
                    }
                    result.push(Segment::Key(source[start..cursor].to_owned()));
                    cursor += 2;
                } else {
                    let start = cursor;
                    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                        cursor += 1;
                    }
                    if start == cursor || bytes.get(cursor) != Some(&b']') {
                        return Err(PathError::Invalid(format!(
                            "invalid array index in {source}"
                        )));
                    }
                    let index = source[start..cursor]
                        .parse::<usize>()
                        .map_err(|_| PathError::Invalid("array index is too large".into()))?;
                    result.push(Segment::Index(index));
                    cursor += 1;
                }
            }
            _ => {
                return Err(PathError::Invalid(format!(
                    "unexpected path syntax in {source}"
                )))
            }
        }
        if result.len() > limits.max_depth {
            return Err(PathError::Limit("path depth limit exceeded".into()));
        }
    }
    Ok(result)
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

/// Return scalar matches as (path, value), traversing wildcard branches in source order.
pub fn extract_scalars<'a>(path: &JsonPath, value: &'a Value) -> Vec<(String, &'a Value)> {
    let mut matches = Vec::new();
    let mut current = vec![(value, String::from("$"))];
    for segment in &path.segments {
        let mut next = Vec::new();
        for (node, concrete) in current {
            match segment {
                Segment::Key(key) => {
                    if let Some(child) = node.get(key) {
                        next.push((child, format!("{concrete}.{key}")));
                    }
                }
                Segment::Index(index) => {
                    if let Some(child) = node.get(*index) {
                        next.push((child, format!("{concrete}[{index}]")));
                    }
                }
                Segment::Any => match node {
                    Value::Array(items) => next.extend(
                        items
                            .iter()
                            .enumerate()
                            .map(|(i, child)| (child, format!("{concrete}[{i}]"))),
                    ),
                    Value::Object(items) => next.extend(
                        items
                            .iter()
                            .map(|(key, child)| (child, format!("{concrete}.{key}"))),
                    ),
                    _ => {}
                },
            }
        }
        current = next;
    }
    for (node, concrete) in current {
        if node.is_null() || node.is_boolean() || node.is_number() || node.is_string() {
            matches.push((concrete, node));
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_bounded_paths() {
        let paths = parse_paths(["$.items[*].id", "$['a-b'][0]"], PathLimits::default()).unwrap();
        let value: Value =
            serde_json::from_str(r#"{"items":[{"id":1},{"id":2}],"a-b":[true]}"#).unwrap();
        assert_eq!(
            extract_scalars(&paths[0], &value)
                .iter()
                .map(|(_, v)| *v)
                .collect::<Vec<_>>(),
            vec![&Value::from(1), &Value::from(2)]
        );
        assert_eq!(extract_scalars(&paths[1], &value).len(), 1);
    }

    #[test]
    fn enforces_depth_and_path_count_limits() {
        let limits = PathLimits {
            max_depth: 1,
            max_token_bytes: 32,
            max_paths: 1,
        };
        assert!(matches!(
            parse_paths(["$.a.b"], limits),
            Err(PathError::Limit(_))
        ));
        assert!(matches!(
            parse_paths(["$", "$.a"], limits),
            Err(PathError::Limit(_))
        ));
    }
}
