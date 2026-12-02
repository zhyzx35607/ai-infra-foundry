use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use serde_json::{Number, Value};
use std::fmt;
use std::io::Read;

#[derive(Debug, Clone, PartialEq)]
pub struct QueryError {
    pub kind: &'static str,
    pub message: String,
    pub start: usize,
    pub end: usize,
}
impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at {}..{}: {}",
            self.kind, self.start, self.end, self.message
        )
    }
}
impl std::error::Error for QueryError {}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Root,
    Dot,
    Star,
    Ident(String),
    Index(usize),
    Filter(String, Cmp, Scalar),
}
#[derive(Debug, Clone, PartialEq)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Debug, Clone, PartialEq)]
enum Scalar {
    String(String),
    Number(Number),
    Bool(bool),
    Null,
}
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Key(String),
    Index(usize),
    Wildcard,
    Filter(String, Cmp, Scalar),
}
#[derive(Debug, Clone)]
pub struct Query {
    steps: Vec<Step>,
    spans: Vec<(usize, usize)>,
}

fn qerr(kind: &'static str, msg: impl Into<String>, start: usize, end: usize) -> QueryError {
    QueryError {
        kind,
        message: msg.into(),
        start,
        end,
    }
}

pub fn parse(query: &str) -> Result<Query, QueryError> {
    let mut chars = query.char_indices().peekable();
    let mut toks = Vec::new();
    while let Some((i, c)) = chars.next() {
        let end = i + c.len_utf8();
        let kind = match c {
            '$' => TokenKind::Root,
            '.' => TokenKind::Dot,
            '*' => TokenKind::Star,
            '[' => {
                let Some((j, first)) = chars.peek().copied() else {
                    return Err(qerr("syntax", "unclosed bracket", i, end));
                };
                if first == '?' {
                    chars.next();
                    if chars.next().map(|x| x.1) != Some('(') {
                        return Err(qerr("syntax", "expected '(' after [?", i, j + 1));
                    }
                    let mut body = String::new();
                    let mut close = None;
                    for (k, ch) in chars.by_ref() {
                        if ch == ')' {
                            close = Some(k);
                            break;
                        }
                        body.push(ch);
                    }
                    let Some(close_at) = close else {
                        return Err(qerr("syntax", "unclosed filter", i, query.len()));
                    };
                    if chars.next().map(|x| x.1) != Some(']') {
                        return Err(qerr("syntax", "expected ']' after filter", i, close_at + 1));
                    }
                    let (path, cmp, val) = parse_filter(&body, i + 3)?;
                    let e = chars.peek().map_or(query.len(), |x| x.0);
                    toks.push(Token {
                        kind: TokenKind::Filter(path, cmp, val),
                        start: i,
                        end: e,
                    });
                    continue;
                } else if first == '*' {
                    chars.next();
                    if chars.next().map(|x| x.1) != Some(']') {
                        return Err(qerr(
                            "syntax",
                            "expected ']' after wildcard",
                            i,
                            query.len(),
                        ));
                    }
                    TokenKind::Star
                } else {
                    let mut digits = String::new();
                    let mut closed = false;
                    for (_, ch) in chars.by_ref() {
                        if ch == ']' {
                            closed = true;
                            break;
                        }
                        digits.push(ch);
                    }
                    if !closed {
                        return Err(qerr("syntax", "unclosed bracket", i, query.len()));
                    }
                    let idx = digits.parse::<usize>().map_err(|_| {
                        qerr(
                            "unsupported",
                            "only non-negative numeric indices are supported",
                            i,
                            i + digits.len() + 2,
                        )
                    })?;
                    TokenKind::Index(idx)
                }
            }
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                let mut s = String::from(ch);
                while let Some((_, n)) = chars.peek() {
                    if n.is_ascii_alphanumeric() || *n == '_' {
                        s.push(*n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                TokenKind::Ident(s)
            }
            c if c.is_whitespace() => continue,
            _ => {
                return Err(qerr(
                    "unsupported",
                    format!("unsupported character '{c}'"),
                    i,
                    end,
                ))
            }
        };
        let e = chars.peek().map_or(query.len(), |x| x.0).max(end);
        toks.push(Token {
            kind,
            start: i,
            end: e,
        });
    }
    let mut pos = 0;
    let mut steps = Vec::new();
    let mut spans = Vec::new();
    if !matches!(toks.first().map(|t| &t.kind), Some(TokenKind::Root)) {
        return Err(qerr(
            "syntax",
            "query must start with '$'",
            0,
            query.chars().next().map_or(0, char::len_utf8),
        ));
    }
    pos += 1;
    while pos < toks.len() {
        let t = &toks[pos];
        match &t.kind {
            TokenKind::Dot => {
                pos += 1;
                let Some(n) = toks.get(pos) else {
                    return Err(qerr(
                        "syntax",
                        "expected key or wildcard after '.'",
                        t.start,
                        t.end,
                    ));
                };
                match &n.kind {
                    TokenKind::Ident(k) => {
                        steps.push(Step::Key(k.clone()));
                        spans.push((t.start, n.end));
                    }
                    TokenKind::Star => {
                        steps.push(Step::Wildcard);
                        spans.push((t.start, n.end));
                    }
                    _ => {
                        return Err(qerr(
                            "unsupported",
                            "expected a key or wildcard after '.'",
                            n.start,
                            n.end,
                        ))
                    }
                }
                pos += 1;
            }
            TokenKind::Index(i) => {
                steps.push(Step::Index(*i));
                spans.push((t.start, t.end));
                pos += 1;
            }
            TokenKind::Star => {
                steps.push(Step::Wildcard);
                spans.push((t.start, t.end));
                pos += 1;
            }
            TokenKind::Filter(k, c, v) => {
                steps.push(Step::Filter(k.clone(), *c, v.clone()));
                spans.push((t.start, t.end));
                pos += 1;
            }
            TokenKind::Root => return Err(qerr("syntax", "unexpected root token", t.start, t.end)),
            TokenKind::Ident(_) => {
                return Err(qerr(
                    "syntax",
                    "object keys must follow '.'",
                    t.start,
                    t.end,
                ))
            }
        }
    }
    Ok(Query { steps, spans })
}

fn parse_filter(body: &str, offset: usize) -> Result<(String, Cmp, Scalar), QueryError> {
    let s = body.trim();
    if !s.starts_with('@') {
        return Err(qerr(
            "unsupported",
            "filter must start with '@'",
            offset,
            offset + s.len(),
        ));
    }
    let rest = s[1..].trim_start();
    if !rest.starts_with('.') {
        return Err(qerr(
            "unsupported",
            "filter supports direct scalar properties only",
            offset,
            offset + s.len(),
        ));
    }
    let rest = &rest[1..];
    let key_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    if key_end == 0 {
        return Err(qerr(
            "syntax",
            "expected property name in filter",
            offset,
            offset + s.len(),
        ));
    }
    let key = rest[..key_end].to_string();
    let tail = rest[key_end..].trim_start();
    let ops = [
        ("==", Cmp::Eq),
        ("!=", Cmp::Ne),
        ("<=", Cmp::Le),
        (">=", Cmp::Ge),
        ("<", Cmp::Lt),
        (">", Cmp::Gt),
    ];
    let Some((op, cmp)) = ops.iter().find(|(op, _)| tail.starts_with(op)) else {
        return Err(qerr(
            "unsupported",
            "filter requires ==, !=, <, <=, >, or >=",
            offset,
            offset + s.len(),
        ));
    };
    let value = tail[op.len()..].trim();
    let scalar = if value.starts_with('"') {
        serde_json::from_str::<String>(value)
            .map(Scalar::String)
            .map_err(|_| {
                qerr(
                    "syntax",
                    "invalid JSON string literal",
                    offset,
                    offset + s.len(),
                )
            })?
    } else if value == "true" {
        Scalar::Bool(true)
    } else if value == "false" {
        Scalar::Bool(false)
    } else if value == "null" {
        Scalar::Null
    } else {
        Scalar::Number(serde_json::from_str::<Number>(value).map_err(|_| {
            qerr(
                "syntax",
                "filter value must be a JSON scalar",
                offset,
                offset + s.len(),
            )
        })?)
    };
    Ok((key, *cmp, scalar))
}

#[derive(Debug, Clone, Serialize)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_depth: usize,
    pub max_results: usize,
    pub max_query_bytes: usize,
    pub max_query_steps: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 16 * 1024 * 1024,
            max_depth: 256,
            max_results: 10_000,
            max_query_bytes: 16 * 1024,
            max_query_steps: 256,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Ok { results: Vec<Value> },
    Error { error: EngineError },
}
#[derive(Debug, Clone, Serialize)]
pub struct EngineError {
    pub code: String,
    pub message: String,
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}
impl From<QueryError> for EngineError {
    fn from(e: QueryError) -> Self {
        Self {
            code: e.kind.into(),
            message: e.message,
            start: Some(e.start),
            end: Some(e.end),
            line: None,
            column: None,
        }
    }
}

pub fn evaluate<R: Read>(mut input: R, query: &str, limits: &Limits) -> Outcome {
    if query.len() > limits.max_query_bytes {
        return failure(
            "query_limit",
            "query byte limit exceeded",
            Some((limits.max_query_bytes, query.len())),
        );
    }
    let parsed = match parse(query) {
        Ok(q) => q,
        Err(e) => return Outcome::Error { error: e.into() },
    };
    if parsed.steps.len() > limits.max_query_steps {
        let span = parsed.spans.get(limits.max_query_steps).copied();
        return failure("query_limit", "query step limit exceeded", span);
    }
    let limited = input
        .by_ref()
        .take(limits.max_input_bytes.saturating_add(1) as u64);
    let mut de = serde_json::Deserializer::from_reader(limited);
    let seed = ProjectSeed {
        steps: &parsed.steps,
        depth: 0,
        max_depth: limits.max_depth,
        max_results: limits.max_results,
    };
    if parsed.steps.is_empty() {
        if limits.max_results == 0 {
            return failure("result_limit", "query exceeds result count limit", None);
        }
        let mut de = serde_json::Deserializer::from_reader(
            input
                .by_ref()
                .take(limits.max_input_bytes.saturating_add(1) as u64),
        );
        let value = match (ValueSeed {
            depth: 0,
            max_depth: limits.max_depth,
        })
        .deserialize(&mut de)
        {
            Ok(v) => v,
            Err(e) => {
                return failure(
                    if e.to_string().contains("limit: 0")
                        || e.to_string().contains("EOF while parsing")
                    {
                        "input_limit"
                    } else if e.to_string().contains("depth limit") {
                        "depth_limit"
                    } else {
                        "invalid_json"
                    },
                    e.to_string(),
                    None,
                )
            }
        };
        if let Err(e) = de.end() {
            return failure("invalid_json", e.to_string(), None);
        }
        return Outcome::Ok {
            results: vec![value],
        };
    }
    let results = match seed.deserialize(&mut de) {
        Ok(v) => v,
        Err(e) => {
            return failure(
                if e.to_string().contains("limit: 0") || e.to_string().contains("EOF while parsing")
                {
                    "input_limit"
                } else if e.to_string().contains("depth limit") {
                    "depth_limit"
                } else if e.to_string().contains("result limit") {
                    "result_limit"
                } else {
                    "invalid_json"
                },
                e.to_string(),
                None,
            )
        }
    };
    if let Err(e) = de.end() {
        let code =
            if e.to_string().contains("limit: 0") || e.to_string().contains("EOF while parsing") {
                "input_limit"
            } else {
                "invalid_json"
            };
        return failure(code, e.to_string(), None);
    }
    let _source_spans = &parsed.spans;
    Outcome::Ok { results }
}
fn failure(code: &str, msg: impl Into<String>, span: Option<(usize, usize)>) -> Outcome {
    let message = msg.into();
    let line = message
        .split("line ")
        .nth(1)
        .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok());
    let column = message
        .split("column ")
        .nth(1)
        .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok());
    Outcome::Error {
        error: EngineError {
            code: code.into(),
            message,
            start: span.map(|x| x.0),
            end: span.map(|x| x.1),
            line,
            column,
        },
    }
}
fn scalar_cmp(v: &Value, w: &Scalar, c: Cmp) -> bool {
    let rhs = match w {
        Scalar::String(s) => Value::String(s.clone()),
        Scalar::Number(n) => Value::Number(n.clone()),
        Scalar::Bool(b) => Value::Bool(*b),
        Scalar::Null => Value::Null,
    };
    let ord = match (v, &rhs) {
        (Value::Number(a), Value::Number(b)) => a.as_f64().partial_cmp(&b.as_f64()),
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        _ => None,
    };
    match c {
        Cmp::Eq => v == &rhs,
        Cmp::Ne => v != &rhs,
        Cmp::Lt => ord == Some(std::cmp::Ordering::Less),
        Cmp::Le => matches!(
            ord,
            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
        ),
        Cmp::Gt => ord == Some(std::cmp::Ordering::Greater),
        Cmp::Ge => matches!(
            ord,
            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
        ),
    }
}

#[derive(Clone, Copy)]
struct ProjectSeed<'a> {
    steps: &'a [Step],
    depth: usize,
    max_depth: usize,
    max_results: usize,
}
impl<'de> DeserializeSeed<'de> for ProjectSeed<'_> {
    type Value = Vec<Value>;
    fn deserialize<D: serde::de::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        if self.depth > self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        let mut visitor = ProjectVisitor { seed: self };
        d.deserialize_any(&mut visitor)
    }
}
struct ProjectVisitor<'a> {
    seed: ProjectSeed<'a>,
}
#[derive(Clone, Copy)]
struct FilterSeed<'a> {
    key: &'a str,
    cmp: Cmp,
    want: &'a Scalar,
    depth: usize,
    max_depth: usize,
}
impl<'de> DeserializeSeed<'de> for FilterSeed<'_> {
    type Value = bool;
    fn deserialize<D: serde::de::Deserializer<'de>>(self, d: D) -> Result<bool, D::Error> {
        d.deserialize_any(FilterVisitor {
            seed: self,
            matched: false,
        })
    }
}
struct FilterVisitor<'a> {
    seed: FilterSeed<'a>,
    matched: bool,
}
impl<'de> Visitor<'de> for FilterVisitor<'_> {
    type Value = bool;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<bool, A::Error> {
        if self.seed.depth >= self.seed.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        while let Some(k) = map.next_key::<String>()? {
            if k == self.seed.key {
                let v: Value = map.next_value_seed(ValueSeed {
                    depth: self.seed.depth + 1,
                    max_depth: self.seed.max_depth,
                })?;
                self.matched = scalar_cmp(&v, self.seed.want, self.seed.cmp)
            } else {
                map.next_value_seed(IgnoreSeed {
                    depth: self.seed.depth + 1,
                    max_depth: self.seed.max_depth,
                })?
            }
        }
        Ok(self.matched)
    }
}
impl<'de> Visitor<'de> for &mut ProjectVisitor<'_> {
    type Value = Vec<Value>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        self.scalar(Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        self.scalar(Value::Number(v.into()))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        self.scalar(Value::Number(v.into()))
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        self.scalar(
            Number::from_f64(v)
                .map(Value::Number)
                .ok_or_else(|| E::custom("invalid number"))?,
        )
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        self.scalar(Value::String(v.into()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        self.scalar(Value::String(v))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.scalar(Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.scalar(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        if self.seed.depth >= self.seed.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        let mut out = Vec::new();
        let idx = self.seed.steps.first();
        let selected = matches!(idx, Some(Step::Wildcard))
            || matches!(idx, Some(Step::Filter(..)))
            || matches!(idx, Some(Step::Index(_)));
        let mut index = 0usize;
        loop {
            let take = match idx {
                Some(Step::Wildcard) => true,
                Some(Step::Index(want)) => index == *want,
                _ => false,
            };
            let value = if matches!(idx, Some(Step::Filter(..))) {
                match idx {
                    Some(Step::Filter(key, cmp, want)) => {
                        let matched = seq.next_element_seed(FilterSeed {
                            key,
                            cmp: *cmp,
                            want,
                            depth: self.seed.depth + 1,
                            max_depth: self.seed.max_depth,
                        })?;
                        let Some(matched) = matched else { break };
                        let value = seq.next_element_seed(ProjectSeed {
                            steps: if matched { &self.seed.steps[1..] } else { &[] },
                            depth: self.seed.depth + 1,
                            max_depth: self.seed.max_depth,
                            max_results: self.seed.max_results,
                        })?;
                        let Some(value) = value else { break };
                        (matched, value)
                    }
                    _ => unreachable!(),
                }
            } else {
                let steps = if take { &self.seed.steps[1..] } else { &[] };
                let Some(value) = seq.next_element_seed(ProjectSeed {
                    steps,
                    depth: self.seed.depth + 1,
                    max_depth: self.seed.max_depth,
                    max_results: self.seed.max_results,
                })?
                else {
                    break;
                };
                (take, value)
            };
            let (take, value) = value;
            if selected && take {
                out.extend(value);
                if out.len() > self.seed.max_results {
                    return Err(serde::de::Error::custom("result limit exceeded"));
                }
            }
            index += 1;
        }
        Ok(out)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        if self.seed.depth >= self.seed.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        let mut selected = Vec::new();
        let first = self.seed.steps.first();
        while let Some(key) = map.next_key::<String>()? {
            let take = match first {
                Some(Step::Key(k)) => key == *k,
                Some(Step::Wildcard) => true,
                _ => false,
            };
            if take {
                let value: Value = map.next_value_seed(ValueSeed {
                    depth: self.seed.depth + 1,
                    max_depth: self.seed.max_depth,
                })?;
                if self.seed.steps.len() == 1 {
                    selected.push(value);
                } else {
                    selected.extend(project_value(
                        value,
                        &self.seed.steps[1..],
                        self.seed.max_results,
                    )?);
                }
                if selected.len() > self.seed.max_results {
                    return Err(serde::de::Error::custom("result limit exceeded"));
                }
            } else {
                map.next_value_seed(IgnoreSeed {
                    depth: self.seed.depth + 1,
                    max_depth: self.seed.max_depth,
                })?;
            }
        }
        Ok(selected)
    }
}
impl ProjectVisitor<'_> {
    fn scalar<E: serde::de::Error>(&mut self, value: Value) -> Result<Vec<Value>, E> {
        if self.seed.steps.is_empty() {
            Ok(vec![value])
        } else {
            Ok(Vec::new())
        }
    }
}
fn project_value<E: serde::de::Error>(
    value: Value,
    steps: &[Step],
    max_results: usize,
) -> Result<Vec<Value>, E> {
    let mut values = vec![value];
    for step in steps {
        let mut next = Vec::new();
        for node in values {
            match step {
                Step::Key(k) => {
                    if let Some(v) = node.get(k) {
                        next.push(v.clone())
                    }
                }
                Step::Index(i) => {
                    if let Some(v) = node.get(*i) {
                        next.push(v.clone())
                    }
                }
                Step::Wildcard => {
                    if let Some(a) = node.as_array() {
                        next.extend(a.iter().cloned())
                    } else if let Some(o) = node.as_object() {
                        next.extend(o.values().cloned())
                    }
                }
                Step::Filter(k, c, w) => {
                    if let Some(a) = node.as_array() {
                        next.extend(
                            a.iter()
                                .filter(|v| v.get(k).is_some_and(|x| scalar_cmp(x, w, *c)))
                                .cloned(),
                        )
                    }
                }
            }
            if next.len() > max_results {
                return Err(E::custom("result limit exceeded"));
            }
        }
        values = next;
    }
    Ok(values)
}

struct ValueSeed {
    depth: usize,
    max_depth: usize,
}
impl<'de> DeserializeSeed<'de> for ValueSeed {
    type Value = Value;
    fn deserialize<D: serde::de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        if self.depth > self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        d.deserialize_any(ValueVisitor {
            depth: self.depth,
            max_depth: self.max_depth,
        })
    }
}
struct ValueVisitor {
    depth: usize,
    max_depth: usize,
}
impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bounded JSON value")
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("invalid float"))
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Value, E> {
        if self.depth > self.max_depth {
            return Err(E::custom("depth limit exceeded"));
        }
        Ok(Value::String(v.into()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Value, E> {
        if self.depth > self.max_depth {
            return Err(E::custom("depth limit exceeded"));
        }
        Ok(Value::String(v))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
        if self.depth > self.max_depth {
            return Err(E::custom("depth limit exceeded"));
        }
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        if self.depth >= self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        let mut v = Vec::new();
        while let Some(x) = a.next_element_seed(ValueSeed {
            depth: self.depth + 1,
            max_depth: self.max_depth,
        })? {
            v.push(x)
        }
        Ok(Value::Array(v))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        if self.depth >= self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        let mut v = serde_json::Map::new();
        while let Some(k) = a.next_key::<String>()? {
            v.insert(
                k,
                a.next_value_seed(ValueSeed {
                    depth: self.depth + 1,
                    max_depth: self.max_depth,
                })?,
            );
        }
        Ok(Value::Object(v))
    }
}

struct IgnoreSeed {
    depth: usize,
    max_depth: usize,
}
impl<'de> DeserializeSeed<'de> for IgnoreSeed {
    type Value = ();
    fn deserialize<D: serde::de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_ignored_any(IgnoreVisitor {
            depth: self.depth,
            max_depth: self.max_depth,
        })
    }
}
struct IgnoreVisitor {
    depth: usize,
    max_depth: usize,
}
impl<'de> Visitor<'de> for IgnoreVisitor {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
        if self.depth >= self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        while a
            .next_element_seed(IgnoreSeed {
                depth: self.depth + 1,
                max_depth: self.max_depth,
            })?
            .is_some()
        {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
        if self.depth >= self.max_depth {
            return Err(serde::de::Error::custom("depth limit exceeded"));
        }
        while a.next_key::<String>()?.is_some() {
            a.next_value_seed(IgnoreSeed {
                depth: self.depth + 1,
                max_depth: self.max_depth,
            })?
        }
        Ok(())
    }
}
