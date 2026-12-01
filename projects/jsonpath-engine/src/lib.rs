use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub offset: usize,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}: {}", self.code, self.offset, self.message)
    }
}

impl std::error::Error for Diagnostic {}

#[derive(Debug, Clone)]
enum Step {
    Key(String),
    Index(usize),
    Wildcard,
    Filter(String, Compare, Value),
}

#[derive(Debug, Clone, Copy)]
enum Compare {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_steps: usize,
    pub max_depth: usize,
    pub max_results: usize,
    pub max_expression_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: 1_000_000,
            max_depth: 128,
            max_results: 10_000,
            max_expression_bytes: 4096,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Query {
    steps: Vec<Step>,
    limits: Limits,
}

impl Query {
    pub fn compile(expression: &str, limits: Limits) -> Result<Self, Diagnostic> {
        let bytes = expression.as_bytes();
        if bytes.len() > limits.max_expression_bytes {
            return Err(error(
                "EXPRESSION_LIMIT",
                "expression exceeds configured byte limit",
                limits.max_expression_bytes,
            ));
        }
        if bytes.first() != Some(&b'$') {
            return Err(error("SYNTAX", "expression must start with '$'", 0));
        }

        let mut index = 1;
        let mut steps = Vec::new();
        while index < bytes.len() {
            if steps.len() >= limits.max_depth {
                return Err(error(
                    "DEPTH_LIMIT",
                    "query depth exceeds configured limit",
                    index,
                ));
            }
            match bytes[index] {
                b'.' => {
                    index += 1;
                    if bytes.get(index) == Some(&b'.') {
                        return Err(error(
                            "UNSUPPORTED",
                            "recursive descent is not supported",
                            index - 1,
                        ));
                    }
                    if bytes.get(index) == Some(&b'*') {
                        steps.push(Step::Wildcard);
                        index += 1;
                    } else {
                        let start = index;
                        while bytes
                            .get(index)
                            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                        {
                            index += 1;
                        }
                        if start == index {
                            return Err(error("SYNTAX", "expected property name", index));
                        }
                        steps.push(Step::Key(expression[start..index].to_owned()));
                    }
                }
                b'[' => {
                    let start = index;
                    index += 1;
                    match bytes.get(index) {
                        Some(b'\'' | b'"') => {
                            let quote = bytes[index];
                            index += 1;
                            let key_start = index;
                            while index < bytes.len() && bytes[index] != quote {
                                if bytes[index] == b'\\' { return Err(error("UNSUPPORTED", "escaped quoted properties are not supported", index)); }
                                index += 1;
                            }
                            if index == bytes.len() { return Err(error("SYNTAX", "unterminated quoted property", start)); }
                            let key = expression[key_start..index].to_owned();
                            index += 1;
                            if bytes.get(index) != Some(&b']') { return Err(error("SYNTAX", "expected closing bracket", index)); }
                            index += 1;
                            steps.push(Step::Key(key));
                        }
                        Some(b'*') => {
                            index += 1;
                            if bytes.get(index) != Some(&b']') { return Err(error("SYNTAX", "expected closing bracket", index)); }
                            index += 1;
                            steps.push(Step::Wildcard);
                        }
                        Some(b'?') if bytes.get(index + 1) == Some(&b'(') => {
                            index += 2;
                            let filter_start = index;
                            while index < bytes.len() && bytes[index] != b')' { index += 1; }
                            if index == bytes.len() { return Err(error("SYNTAX", "unterminated filter", start)); }
                            let filter = parse_filter(expression[filter_start..index].trim(), filter_start)?;
                            index += 1;
                            if bytes.get(index) != Some(&b']') { return Err(error("SYNTAX", "expected closing bracket", index)); }
                            index += 1;
                            steps.push(filter);
                        }
                        Some(byte) if byte.is_ascii_digit() => {
                            let number_start = index;
                            while bytes.get(index).is_some_and(u8::is_ascii_digit) { index += 1; }
                            let number = expression[number_start..index].parse().map_err(|_| error("SYNTAX", "invalid array index", number_start))?;
                            if bytes.get(index) != Some(&b']') { return Err(error("SYNTAX", "expected closing bracket", index)); }
                            index += 1;
                            steps.push(Step::Index(number));
                        }
                        _ => return Err(error("UNSUPPORTED", "only properties, non-negative indices, wildcards, and direct filters are supported", start)),
                    }
                }
                _ => return Err(error("UNSUPPORTED", "unsupported JSONPath operator", index)),
            }
        }
        Ok(Self { steps, limits })
    }

    pub fn evaluate<'a>(&self, root: &'a Value) -> Result<Vec<&'a Value>, Diagnostic> {
        let mut current = vec![root];
        let mut work = 0usize;
        for step in &self.steps {
            let mut next = Vec::new();
            for value in current {
                charge_work(&mut work, self.limits.max_steps)?;
                match step {
                    Step::Key(key) => {
                        if let Some(found) = value.get(key) {
                            next.push(found);
                        }
                    }
                    Step::Index(index) => {
                        if let Some(found) = value.get(*index) {
                            next.push(found);
                        }
                    }
                    Step::Wildcard => match value {
                        Value::Array(array) => {
                            for item in array {
                                charge_work(&mut work, self.limits.max_steps)?;
                                next.push(item);
                            }
                        }
                        Value::Object(object) => {
                            let mut entries = object.iter().collect::<Vec<_>>();
                            entries.sort_by(|left, right| left.0.cmp(right.0));
                            for (_, item) in entries {
                                charge_work(&mut work, self.limits.max_steps)?;
                                next.push(item);
                            }
                        }
                        _ => {}
                    },
                    Step::Filter(key, operation, expected) => {
                        if let Value::Array(array) = value {
                            for item in array {
                                charge_work(&mut work, self.limits.max_steps)?;
                                if item
                                    .get(key)
                                    .is_some_and(|actual| compare(actual, *operation, expected))
                                {
                                    next.push(item);
                                }
                            }
                        }
                    }
                }
                if next.len() > self.limits.max_results {
                    return Err(error(
                        "RESULT_LIMIT",
                        "query result count exceeds configured limit",
                        0,
                    ));
                }
            }
            current = next;
        }
        Ok(current)
    }
}

fn charge_work(work: &mut usize, limit: usize) -> Result<(), Diagnostic> {
    *work = work.saturating_add(1);
    if *work > limit {
        return Err(error(
            "TRAVERSAL_LIMIT",
            "query traversal exceeds configured work",
            0,
        ));
    }
    Ok(())
}

fn compare(left: &Value, operation: Compare, right: &Value) -> bool {
    let ordering = match (left, right) {
        (Value::Number(a), Value::Number(b)) => match compare_numbers(a, b) {
            Some(ordering) => ordering,
            None => return false,
        },
        (Value::String(a), Value::String(b)) => a.cmp(b),
        _ => {
            return match operation {
                Compare::Eq => left == right,
                Compare::Ne => left != right,
                _ => false,
            }
        }
    };
    match operation {
        Compare::Eq => ordering.is_eq(),
        Compare::Ne => !ordering.is_eq(),
        Compare::Gt => ordering.is_gt(),
        Compare::Ge => !ordering.is_lt(),
        Compare::Lt => ordering.is_lt(),
        Compare::Le => !ordering.is_gt(),
    }
}

fn compare_numbers(
    left: &serde_json::Number,
    right: &serde_json::Number,
) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    match (left.as_i64(), left.as_u64(), right.as_i64(), right.as_u64()) {
        (Some(a), _, Some(b), _) => Some(a.cmp(&b)),
        (_, Some(a), _, Some(b)) => Some(a.cmp(&b)),
        (Some(a), _, _, Some(b)) => Some(if a < 0 {
            Ordering::Less
        } else {
            (a as u64).cmp(&b)
        }),
        (_, Some(a), Some(b), _) => Some(if b < 0 {
            Ordering::Greater
        } else {
            a.cmp(&(b as u64))
        }),
        _ => left.as_f64()?.partial_cmp(&right.as_f64()?),
    }
}

fn parse_filter(source: &str, offset: usize) -> Result<Step, Diagnostic> {
    let source = source
        .trim()
        .strip_prefix('@')
        .ok_or_else(|| error("UNSUPPORTED", "filter must begin with @", offset))?;
    let source = source
        .strip_prefix('.')
        .ok_or_else(|| error("UNSUPPORTED", "filter requires a direct property", offset))?;
    let operators = [
        (">=", Compare::Ge),
        ("<=", Compare::Le),
        ("==", Compare::Eq),
        ("!=", Compare::Ne),
        (">", Compare::Gt),
        ("<", Compare::Lt),
    ];
    for (symbol, operation) in operators {
        if let Some(position) = source.find(symbol) {
            let key = source[..position].trim();
            let literal = source[position + symbol.len()..].trim();
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            {
                return Err(error(
                    "UNSUPPORTED",
                    "filter property must be a simple name",
                    offset,
                ));
            }
            let value: Value = serde_json::from_str(literal).map_err(|_| {
                error(
                    "UNSUPPORTED",
                    "filter literal must be a JSON scalar",
                    offset + position + symbol.len(),
                )
            })?;
            if value.is_array() || value.is_object() {
                return Err(error(
                    "UNSUPPORTED",
                    "filter literal must be a JSON scalar",
                    offset,
                ));
            }
            return Ok(Step::Filter(key.to_owned(), operation, value));
        }
    }
    Err(error(
        "UNSUPPORTED",
        "unsupported filter expression",
        offset,
    ))
}

fn error(code: &'static str, message: &str, offset: usize) -> Diagnostic {
    Diagnostic {
        code,
        message: message.to_owned(),
        offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(source: &str) -> Value {
        serde_json::from_str(source).unwrap()
    }
    fn query(expression: &str) -> Query {
        Query::compile(expression, Limits::default()).unwrap()
    }

    #[test]
    fn supports_paths_filters_and_stable_wildcard_order() {
        let document = value(
            r#"{"users":[{"name":"b","age":9},{"name":"a","age":20}],"object":{"z":1,"a":2}}"#,
        );
        let names = query("$.users[?(@.age >= 18)].name")
            .evaluate(&document)
            .unwrap();
        assert_eq!(names, vec![&value(r#""a""#)]);
        let ordered = query("$.object.*").evaluate(&document).unwrap();
        assert_eq!(ordered, vec![&value("2"), &value("1")]);
    }

    #[test]
    fn compares_large_numbers_without_float_rounding() {
        let document = value(r#"{"n":9007199254740993}"#);
        assert_eq!(
            query("$[?(@.n > 9007199254740992)]")
                .evaluate(&value(&format!("[{}]", document)))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn rejects_unsupported_syntax_with_offsets_and_enforces_compile_bounds() {
        assert_eq!(
            Query::compile("$..x", Limits::default()).unwrap_err().code,
            "UNSUPPORTED"
        );
        assert_eq!(
            Query::compile(
                "$.a.b",
                Limits {
                    max_depth: 1,
                    ..Limits::default()
                }
            )
            .unwrap_err()
            .code,
            "DEPTH_LIMIT"
        );
        assert_eq!(
            Query::compile("$.a[", Limits::default())
                .unwrap_err()
                .offset,
            3
        );
    }

    #[test]
    fn enforces_work_and_result_bounds() {
        let document = value("[1,2,3]");
        let result_limited = Query::compile(
            "$[*]",
            Limits {
                max_results: 2,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(
            result_limited.evaluate(&document).unwrap_err().code,
            "RESULT_LIMIT"
        );
        let work_limited = Query::compile(
            "$[*]",
            Limits {
                max_steps: 2,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(
            work_limited.evaluate(&document).unwrap_err().code,
            "TRAVERSAL_LIMIT"
        );
    }
}
