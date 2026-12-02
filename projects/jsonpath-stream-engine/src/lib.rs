use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::io::Read;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    Field {
        name: String,
    },
    Index {
        index: usize,
    },
    Wildcard,
    RecursiveField {
        name: Option<String>,
    },
    Slice {
        start: Option<isize>,
        end: Option<isize>,
        step: isize,
    },
    Filter {
        predicate: Predicate,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Compare {
        path: Vec<String>,
        operator: CompareOp,
        value: Value,
    },
    Exists {
        path: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompiledQuery {
    pub version: u32,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub max_depth: usize,
    pub max_matches: usize,
    pub max_input_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 128,
            max_matches: 100_000,
            max_input_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
pub enum QueryError {
    Syntax(String),
    Invalid(String),
    Input(String),
    Limit(String),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(s) => write!(f, "syntax_error: {s}"),
            Self::Invalid(s) => write!(f, "invalid_query: {s}"),
            Self::Input(s) => write!(f, "input_error: {s}"),
            Self::Limit(s) => write!(f, "limit_exceeded: {s}"),
        }
    }
}
impl std::error::Error for QueryError {}

pub fn compile(source: &str) -> Result<CompiledQuery, QueryError> {
    let bytes = source.as_bytes();
    if bytes.first() != Some(&b'$') {
        return Err(QueryError::Syntax("path must start with '$'".into()));
    }
    let mut i = 1;
    let mut steps = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'.' {
            i += 1;
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'*' {
                    steps.push(Step::RecursiveField { name: None });
                    i += 1;
                } else {
                    let name = read_ident(source, &mut i)?;
                    steps.push(Step::RecursiveField { name: Some(name) });
                }
            } else if i < bytes.len() && bytes[i] == b'*' {
                steps.push(Step::Wildcard);
                i += 1;
            } else {
                steps.push(Step::Field {
                    name: read_ident(source, &mut i)?,
                });
            }
        } else if bytes[i] == b'[' {
            i += 1;
            if i >= bytes.len() {
                return Err(QueryError::Syntax("unterminated bracket".into()));
            }
            if bytes[i] == b'?' {
                i += 1;
                if bytes.get(i) != Some(&b'(') {
                    return Err(QueryError::Syntax("filter requires '?('".into()));
                }
                i += 1;
                let close = find_filter_end(source, i)?;
                let predicate = parse_predicate(source[i..close].trim())?;
                steps.push(Step::Filter { predicate });
                i = close + 2;
            } else if bytes[i] == b'*' {
                steps.push(Step::Wildcard);
                i += 1;
                if bytes.get(i) != Some(&b']') {
                    return Err(QueryError::Syntax("expected ']'".into()));
                }
                i += 1;
            } else if bytes[i] == b'\'' || bytes[i] == b'"' {
                let quote = bytes[i];
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                if i == bytes.len() {
                    return Err(QueryError::Syntax("unterminated quoted field".into()));
                }
                let name = source[start..i].to_string();
                i += 1;
                if bytes.get(i) != Some(&b']') {
                    return Err(QueryError::Syntax("expected ']' after field".into()));
                }
                i += 1;
                steps.push(Step::Field { name });
            } else {
                let end = source[i..]
                    .find(']')
                    .ok_or_else(|| QueryError::Syntax("unterminated bracket".into()))?
                    + i;
                let text = source[i..end].trim();
                if text.contains(':') {
                    let parts: Vec<_> = text.split(':').collect();
                    if parts.len() > 3 {
                        return Err(QueryError::Syntax("slice has too many components".into()));
                    }
                    let number = |part: &str| -> Result<Option<isize>, QueryError> {
                        if part.trim().is_empty() {
                            Ok(None)
                        } else {
                            part.trim()
                                .parse()
                                .map(Some)
                                .map_err(|_| QueryError::Syntax("invalid slice integer".into()))
                        }
                    };
                    let start = number(parts[0])?;
                    let end = number(parts[1])?;
                    let step = if parts.len() == 3 {
                        number(parts[2])?.unwrap_or(1)
                    } else {
                        1
                    };
                    if step == 0 {
                        return Err(QueryError::Invalid("slice step cannot be zero".into()));
                    }
                    steps.push(Step::Slice { start, end, step });
                } else {
                    let index: usize = text.parse().map_err(|_| {
                        QueryError::Syntax("array index must be a nonnegative integer".into())
                    })?;
                    steps.push(Step::Index { index });
                }
                i = end + 1;
            }
        } else {
            return Err(QueryError::Syntax(format!(
                "unexpected character at byte {i}"
            )));
        }
    }
    if steps.is_empty() {
        return Ok(CompiledQuery { version: 1, steps });
    }
    Ok(CompiledQuery { version: 1, steps })
}

fn find_filter_end(source: &str, start: usize) -> Result<usize, QueryError> {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut quote = None;
    while i + 1 < bytes.len() {
        if let Some(q) = quote {
            if bytes[i] == q {
                quote = None;
            }
        } else if bytes[i] == b'\'' || bytes[i] == b'"' {
            quote = Some(bytes[i]);
        } else if bytes[i] == b')' && bytes[i + 1] == b']' {
            return Ok(i);
        }
        i += 1;
    }
    Err(QueryError::Syntax("unterminated filter".into()))
}

fn read_ident(source: &str, i: &mut usize) -> Result<String, QueryError> {
    let start = *i;
    while *i < source.len()
        && (source.as_bytes()[*i].is_ascii_alphanumeric()
            || source.as_bytes()[*i] == b'_'
            || source.as_bytes()[*i] == b'-')
    {
        *i += 1;
    }
    if *i == start {
        Err(QueryError::Syntax("expected field name".into()))
    } else {
        Ok(source[start..*i].to_string())
    }
}

fn parse_predicate(text: &str) -> Result<Predicate, QueryError> {
    if let Some(path) = text.strip_prefix("!") {
        return Ok(Predicate::Exists {
            path: parse_relative(path.trim())?,
        });
    }
    let (left, op, right) = [
        ("==", CompareOp::Eq),
        ("!=", CompareOp::Ne),
        (">=", CompareOp::Ge),
        ("<=", CompareOp::Le),
        (">", CompareOp::Gt),
        ("<", CompareOp::Lt),
    ]
    .into_iter()
    .find_map(|(s, op)| {
        text.find(s)
            .map(|at| (&text[..at], op, &text[at + s.len()..]))
    })
    .ok_or_else(|| QueryError::Syntax("filter requires a typed comparison".into()))?;
    let path = parse_relative(left.trim())?;
    let value: Value = serde_json::from_str(right.trim())
        .map_err(|e| QueryError::Syntax(format!("invalid comparison literal: {e}")))?;
    Ok(Predicate::Compare {
        path,
        operator: op,
        value,
    })
}

fn parse_relative(text: &str) -> Result<Vec<String>, QueryError> {
    let text = text
        .strip_prefix('@')
        .ok_or_else(|| QueryError::Syntax("filter path must start with '@'".into()))?;
    let mut result = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix('.') {
            let n = tail.find(['.', '[']).unwrap_or(tail.len());
            if n == 0 {
                return Err(QueryError::Syntax("empty filter path component".into()));
            }
            result.push(tail[..n].to_string());
            rest = &tail[n..];
        } else if let Some(tail) = rest.strip_prefix("['") {
            let n = tail
                .find("']")
                .ok_or_else(|| QueryError::Syntax("unterminated filter field".into()))?;
            result.push(tail[..n].to_string());
            rest = &tail[n + 2..];
        } else {
            return Err(QueryError::Syntax("unsupported filter path".into()));
        }
    }
    Ok(result)
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub input_bytes: usize,
    pub tokens: usize,
    pub visited_nodes: usize,
    pub matches: usize,
}

pub fn evaluate<R: Read>(
    reader: R,
    query: &CompiledQuery,
    limits: &Limits,
) -> Result<(Vec<Value>, Stats), QueryError> {
    if query.version != 1 {
        return Err(QueryError::Invalid(format!(
            "unsupported IR version {}",
            query.version
        )));
    }
    let mut limited = reader.take(limits.max_input_bytes as u64 + 1);
    let mut de = serde_json::Deserializer::from_reader(&mut limited);
    let mut stats = Stats {
        input_bytes: 0,
        ..Stats::default()
    };
    let root = ValueSeed {
        depth: 0,
        max_depth: limits.max_depth,
        tokens: &mut stats.tokens,
    }
    .deserialize(&mut de)
    .map_err(|e| QueryError::Input(e.to_string()))?;
    de.end().map_err(|e| QueryError::Input(e.to_string()))?;
    let input_bytes = limited.limit();
    let bytes_read = limits.max_input_bytes as u64 + 1 - input_bytes;
    if bytes_read > limits.max_input_bytes as u64 {
        return Err(QueryError::Limit("input byte limit".into()));
    }
    stats.input_bytes = bytes_read as usize;
    let mut current = vec![&root];
    for step in &query.steps {
        let mut next = Vec::new();
        for node in current {
            match step {
                Step::Wildcard => match node {
                    Value::Array(values) => next.extend(values.iter()),
                    Value::Object(values) => next.extend(values.values()),
                    _ => {}
                },
                Step::Filter { predicate } => match node {
                    Value::Array(values) => {
                        for value in values {
                            if matches_predicate(value, predicate) {
                                next.push(value);
                            }
                        }
                    }
                    Value::Object(values) => {
                        for value in values.values() {
                            if matches_predicate(value, predicate) {
                                next.push(value);
                            }
                        }
                    }
                    _ => {}
                },
                Step::Slice { start, end, step } => {
                    if let Value::Array(values) = node {
                        let n = values.len() as isize;
                        let norm = |v: isize| if v < 0 { (n + v).max(0) } else { v.min(n) };
                        let mut i = start.map(norm).unwrap_or(if *step > 0 { 0 } else { n - 1 });
                        let stop = end.map(norm).unwrap_or(if *step > 0 { n } else { -1 });
                        while if *step > 0 { i < stop } else { i > stop } {
                            if i >= 0 && i < n {
                                next.push(&values[i as usize]);
                            }
                            i += step;
                        }
                    }
                }
                _ => apply_step(node, step, &mut next, &mut stats, limits)?,
            }
            if next.len() > limits.max_matches {
                return Err(QueryError::Limit("match count limit".into()));
            }
        }
        current = next;
    }
    stats.matches = current.len();
    Ok((current.into_iter().cloned().collect(), stats))
}

struct ValueSeed<'a> {
    depth: usize,
    max_depth: usize,
    tokens: &'a mut usize,
}
impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(ValueVisitor(self))
    }
}
struct ValueVisitor<'a>(ValueSeed<'a>);
impl<'de> Visitor<'de> for ValueVisitor<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        *self.0.tokens += 1;
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("invalid number"))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::String(v.into()))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::String(v))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        *self.0.tokens += 1;
        Ok(Value::Null)
    }
    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        self.visit_unit()
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        self.check::<A::Error>()?;
        let mut values = Vec::new();
        while let Some(v) = seq.next_element_seed(self.child())? {
            values.push(v);
            *self.0.tokens += 1;
        }
        Ok(Value::Array(values))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        self.check::<A::Error>()?;
        let mut values = serde_json::Map::new();
        while let Some(k) = map.next_key_seed(KeySeed)? {
            let v = map.next_value_seed(self.child())?;
            values.insert(k, v);
            *self.0.tokens += 1;
        }
        Ok(Value::Object(values))
    }
}
impl ValueVisitor<'_> {
    fn check<E: de::Error>(&self) -> Result<(), E> {
        if self.0.depth >= self.0.max_depth {
            Err(E::custom("maximum JSON depth exceeded"))
        } else {
            Ok(())
        }
    }
    fn child(&mut self) -> ValueSeed<'_> {
        ValueSeed {
            depth: self.0.depth + 1,
            max_depth: self.0.max_depth,
            tokens: &mut *self.0.tokens,
        }
    }
}
struct KeySeed;
impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = String;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
        String::deserialize(d)
    }
}

fn apply_step<'a>(
    node: &'a Value,
    step: &Step,
    out: &mut Vec<&'a Value>,
    stats: &mut Stats,
    limits: &Limits,
) -> Result<(), QueryError> {
    stats.visited_nodes += 1;
    match step {
        Step::Field { name } => {
            if let Some(v) = node.get(name) {
                out.push(v);
            }
        }
        Step::Index { index } => {
            if let Some(v) = node.get(*index) {
                out.push(v);
            }
        }
        Step::Wildcard => match node {
            Value::Array(a) => out.extend(a.iter()),
            Value::Object(o) => out.extend(o.values()),
            _ => {}
        },
        Step::RecursiveField { name } => recursive(node, name.as_deref(), out),
        Step::Slice { start, end, step } => {
            if let Value::Array(a) = node {
                let n = a.len() as isize;
                let norm = |v: isize| if v < 0 { (n + v).max(0) } else { v.min(n) };
                let mut i = start.map(norm).unwrap_or(if *step > 0 { 0 } else { n - 1 });
                let stop = end.map(norm).unwrap_or(if *step > 0 { n } else { -1 });
                while if *step > 0 { i < stop } else { i > stop } {
                    if i >= 0 && i < n {
                        out.push(&a[i as usize]);
                    }
                    i += step;
                }
            }
        }
        Step::Filter { predicate } => match node {
            Value::Array(a) => {
                for v in a {
                    if matches_predicate(v, predicate) {
                        out.push(v);
                    }
                }
            }
            Value::Object(o) => {
                for v in o.values() {
                    if matches_predicate(v, predicate) {
                        out.push(v);
                    }
                }
            }
            _ => {}
        },
    }
    if out.len() > limits.max_matches {
        return Err(QueryError::Limit("match count limit".into()));
    }
    Ok(())
}
fn recursive<'a>(node: &'a Value, name: Option<&str>, out: &mut Vec<&'a Value>) {
    match node {
        Value::Object(o) => {
            for (k, v) in o {
                if name.map(|n| n == k).unwrap_or(true) {
                    out.push(v);
                }
                recursive(v, name, out);
            }
        }
        Value::Array(a) => {
            for v in a {
                recursive(v, name, out);
            }
        }
        _ => {}
    }
}
fn matches_predicate(v: &Value, p: &Predicate) -> bool {
    match p {
        Predicate::Exists { path } => relative(v, path).is_some(),
        Predicate::Compare {
            path,
            operator,
            value,
        } => relative(v, path)
            .map(|actual| compare(actual, value, *operator))
            .unwrap_or(false),
    }
}
fn relative<'a>(v: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter()
        .try_fold(v, |at, component| at.get(component.as_str()))
}
fn compare(a: &Value, b: &Value, op: CompareOp) -> bool {
    match op {
        CompareOp::Eq => a == b,
        CompareOp::Ne => a != b,
        _ => {
            let ordering = match (a, b) {
                (Value::Number(x), Value::Number(y)) => match x.as_f64().zip(y.as_f64()) {
                    Some((x, y)) => x.partial_cmp(&y),
                    None => None,
                },
                (Value::String(x), Value::String(y)) => x.partial_cmp(y),
                _ => None,
            };
            match ordering {
                Some(ordering) => match op {
                    CompareOp::Lt => ordering.is_lt(),
                    CompareOp::Le => !ordering.is_gt(),
                    CompareOp::Gt => ordering.is_gt(),
                    CompareOp::Ge => !ordering.is_lt(),
                    _ => false,
                },
                None => false,
            }
        }
    }
}
