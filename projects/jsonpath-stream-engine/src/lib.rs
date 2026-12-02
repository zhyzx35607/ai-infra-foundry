use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt, io::Read};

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
    let b = source.as_bytes();
    if b.first() != Some(&b'$') {
        return Err(QueryError::Syntax("path must start with '$'".into()));
    }
    let mut i = 1;
    let mut steps = Vec::new();
    while i < b.len() {
        if b[i] == b'.' {
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
                if i < b.len() && b[i] == b'*' {
                    steps.push(Step::RecursiveField { name: None });
                    i += 1;
                } else {
                    steps.push(Step::RecursiveField {
                        name: Some(read_ident(source, &mut i)?),
                    });
                }
            } else if i < b.len() && b[i] == b'*' {
                steps.push(Step::Wildcard);
                i += 1;
            } else {
                steps.push(Step::Field {
                    name: read_ident(source, &mut i)?,
                });
            }
        } else if b[i] == b'[' {
            i += 1;
            if i >= b.len() {
                return Err(QueryError::Syntax("unterminated bracket".into()));
            }
            if b[i] == b'?' {
                i += 1;
                if b.get(i) != Some(&b'(') {
                    return Err(QueryError::Syntax("filter requires '?('".into()));
                }
                i += 1;
                let end = find_filter_end(source, i)?;
                steps.push(Step::Filter {
                    predicate: parse_predicate(source[i..end].trim())?,
                });
                i = end + 2;
            } else if b[i] == b'*' {
                i += 1;
                if b.get(i) != Some(&b']') {
                    return Err(QueryError::Syntax("expected ']'".into()));
                }
                i += 1;
                steps.push(Step::Wildcard);
            } else if b[i] == b'\'' || b[i] == b'"' {
                let q = b[i];
                i += 1;
                let start = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                if i == b.len() {
                    return Err(QueryError::Syntax("unterminated quoted field".into()));
                }
                let name = source[start..i].to_string();
                i += 1;
                if b.get(i) != Some(&b']') {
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
                    let p: Vec<_> = text.split(':').collect();
                    if p.len() > 3 {
                        return Err(QueryError::Syntax("slice has too many components".into()));
                    }
                    let num = |s: &str| -> Result<Option<isize>, QueryError> {
                        if s.trim().is_empty() {
                            Ok(None)
                        } else {
                            s.trim()
                                .parse()
                                .map(Some)
                                .map_err(|_| QueryError::Syntax("invalid slice integer".into()))
                        }
                    };
                    let start = num(p[0])?;
                    let endv = num(p[1])?;
                    let step = if p.len() == 3 {
                        num(p[2])?.unwrap_or(1)
                    } else {
                        1
                    };
                    if step == 0 {
                        return Err(QueryError::Invalid("slice step cannot be zero".into()));
                    }
                    steps.push(Step::Slice {
                        start,
                        end: endv,
                        step,
                    });
                } else {
                    let index = text.parse().map_err(|_| {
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
    Ok(CompiledQuery { version: 1, steps })
}
fn find_filter_end(s: &str, start: usize) -> Result<usize, QueryError> {
    let b = s.as_bytes();
    let mut quote = None;
    let mut i = start;
    while i + 1 < b.len() {
        if let Some(q) = quote {
            if b[i] == q {
                quote = None;
            }
        } else if b[i] == b'\'' || b[i] == b'"' {
            quote = Some(b[i]);
        } else if b[i] == b')' && b[i + 1] == b']' {
            return Ok(i);
        }
        i += 1;
    }
    Err(QueryError::Syntax("unterminated filter".into()))
}
fn read_ident(s: &str, i: &mut usize) -> Result<String, QueryError> {
    let st = *i;
    while *i < s.len()
        && (s.as_bytes()[*i].is_ascii_alphanumeric() || matches!(s.as_bytes()[*i], b'_' | b'-'))
    {
        *i += 1;
    }
    if st == *i {
        Err(QueryError::Syntax("expected field name".into()))
    } else {
        Ok(s[st..*i].into())
    }
}
fn parse_predicate(s: &str) -> Result<Predicate, QueryError> {
    if let Some(p) = s.strip_prefix('!') {
        return Ok(Predicate::Exists {
            path: parse_relative(p.trim())?,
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
    .find_map(|(t, o)| s.find(t).map(|i| (&s[..i], o, &s[i + t.len()..])))
    .ok_or_else(|| QueryError::Syntax("filter requires a typed comparison".into()))?;
    let path = parse_relative(left.trim())?;
    let value = serde_json::from_str(right.trim())
        .map_err(|e| QueryError::Syntax(format!("invalid comparison literal: {e}")))?;
    Ok(Predicate::Compare {
        path,
        operator: op,
        value,
    })
}
fn parse_relative(s: &str) -> Result<Vec<String>, QueryError> {
    let mut r = s
        .strip_prefix('@')
        .ok_or_else(|| QueryError::Syntax("filter path must start with '@'".into()))?;
    let mut out = Vec::new();
    while !r.is_empty() {
        if let Some(t) = r.strip_prefix('.') {
            let n = t.find(['.', '[']).unwrap_or(t.len());
            if n == 0 {
                return Err(QueryError::Syntax("empty filter path component".into()));
            }
            out.push(t[..n].into());
            r = &t[n..];
        } else if let Some(t) = r.strip_prefix("['") {
            let n = t
                .find("']")
                .ok_or_else(|| QueryError::Syntax("unterminated filter field".into()))?;
            out.push(t[..n].into());
            r = &t[n + 2..];
        } else {
            return Err(QueryError::Syntax("unsupported filter path".into()));
        }
    }
    Ok(out)
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub input_bytes: usize,
    pub tokens: usize,
    pub visited_nodes: usize,
    pub matches: usize,
}

/// Evaluates from a capped byte stream, parsing one complete value at a time. The parser
/// preserves source order in arrays and maps; output values are retained by definition.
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
    for step in &query.steps {
        if let Step::Slice { step: 0, .. } = step {
            return Err(QueryError::Invalid("slice step cannot be zero".into()));
        }
    }
    let mut limited = reader.take(limits.max_input_bytes as u64 + 1);
    let mut de = serde_json::Deserializer::from_reader(&mut limited);
    let mut stats = Stats::default();
    let root = StreamSeed {
        depth: 0,
        max_depth: limits.max_depth,
        tokens: &mut stats.tokens,
    }
    .deserialize(&mut de)
    .map_err(|e| {
        if e.to_string().contains("maximum JSON depth") {
            QueryError::Limit("maximum JSON depth".into())
        } else {
            QueryError::Input(e.to_string())
        }
    })?;
    de.end().map_err(|e| QueryError::Input(e.to_string()))?;
    let remaining = limited.limit();
    let bytes = limits.max_input_bytes as u64 + 1 - remaining;
    if bytes > limits.max_input_bytes as u64 {
        return Err(QueryError::Limit("input byte limit".into()));
    }
    stats.input_bytes = bytes as usize;
    let mut current: Vec<&Value> = vec![&root];
    for step in &query.steps {
        let mut next = Vec::new();
        for node in current {
            stats.visited_nodes += 1;
            apply(node, step, &mut next, limits.max_matches)?;
            if next.len() > limits.max_matches {
                return Err(QueryError::Limit("match count limit".into()));
            }
        }
        current = next;
    }
    stats.matches = current.len();
    Ok((current.into_iter().cloned().collect(), stats))
}

// Deserialize only the current subtree. Containers are discarded unless an active query
// branch needs them; primitives and selected terminal results remain owned Values.
struct StreamSeed<'a> {
    depth: usize,
    max_depth: usize,
    tokens: &'a mut usize,
}
impl<'de> DeserializeSeed<'de> for StreamSeed<'_> {
    type Value = Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(StreamVisitor(self))
    }
}
struct StreamVisitor<'a>(StreamSeed<'a>);
impl<'de> Visitor<'de> for StreamVisitor<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
        let mut a = Vec::new();
        while let Some(v) = seq.next_element_seed(self.child())? {
            a.push(v);
            *self.0.tokens += 1;
        }
        Ok(Value::Array(a))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        self.check::<A::Error>()?;
        let mut o = serde_json::Map::new();
        while let Some(k) = map.next_key::<String>()? {
            let v = map.next_value_seed(self.child())?;
            o.insert(k, v);
            *self.0.tokens += 1;
        }
        Ok(Value::Object(o))
    }
}
impl StreamVisitor<'_> {
    fn check<E: de::Error>(&self) -> Result<(), E> {
        if self.0.depth >= self.0.max_depth {
            Err(E::custom("maximum JSON depth exceeded"))
        } else {
            Ok(())
        }
    }
    fn child(&mut self) -> StreamSeed<'_> {
        StreamSeed {
            depth: self.0.depth + 1,
            max_depth: self.0.max_depth,
            tokens: &mut *self.0.tokens,
        }
    }
}
fn apply<'a>(
    v: &'a Value,
    s: &Step,
    out: &mut Vec<&'a Value>,
    max_matches: usize,
) -> Result<(), QueryError> {
    match s {
        Step::Field { name } => {
            if let Some(x) = v.get(name) {
                out.push(x);
            }
        }
        Step::Index { index } => {
            if let Some(x) = v.get(*index) {
                out.push(x);
            }
        }
        Step::Wildcard => children(v, out),
        Step::Filter { predicate } => {
            let mut c = Vec::new();
            children(v, &mut c);
            out.extend(c.into_iter().filter(|x| test(x, predicate)));
        }
        Step::RecursiveField { name } => recursive(v, name.as_deref(), out, max_matches)?,
        Step::Slice { start, end, step } => {
            if let Value::Array(a) = v {
                for i in slice_indices(a.len(), *start, *end, *step) {
                    out.push(&a[i]);
                }
            }
        }
    }
    if out.len() > max_matches {
        return Err(QueryError::Limit("match count limit".into()));
    }
    Ok(())
}
fn children<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Array(a) => out.extend(a.iter()),
        Value::Object(o) => out.extend(o.values()),
        _ => {}
    }
}
fn recursive<'a>(
    v: &'a Value,
    n: Option<&str>,
    out: &mut Vec<&'a Value>,
    cap: usize,
) -> Result<(), QueryError> {
    enum Event<'a> {
        Visit(&'a Value),
        Emit(&'a Value),
    }
    let mut stack = vec![Event::Visit(v)];
    while let Some(event) = stack.pop() {
        let cur = match event {
            Event::Emit(x) => {
                out.push(x);
                if out.len() > cap {
                    return Err(QueryError::Limit("match count limit".into()));
                }
                continue;
            }
            Event::Visit(x) => x,
        };
        match cur {
            Value::Object(o) => {
                for (k, x) in o.iter().rev() {
                    if n.map(|name| name == k).unwrap_or(true) {
                        stack.push(Event::Visit(x));
                        stack.push(Event::Emit(x));
                    } else {
                        stack.push(Event::Visit(x));
                    }
                }
            }
            Value::Array(a) => stack.extend(a.iter().rev().map(Event::Visit)),
            _ => {}
        }
    }
    Ok(())
}
fn slice_indices(len: usize, start: Option<isize>, end: Option<isize>, step: isize) -> Vec<usize> {
    let n = len as isize;
    if step > 0 {
        let norm = |x: isize| if x < 0 { (n + x).max(0) } else { x.min(n) };
        let mut i = start.map(norm).unwrap_or(0);
        let stop = end.map(norm).unwrap_or(n);
        let mut v = Vec::new();
        while i < stop {
            if i >= 0 && i < n {
                v.push(i as usize);
            }
            i += step;
        }
        v
    } else {
        let norm = |x: isize| if x < 0 { (n + x).max(-1) } else { x.min(n - 1) };
        let mut i = start.map(norm).unwrap_or(n - 1);
        let stop = end.map(norm).unwrap_or(-1);
        let mut v = Vec::new();
        while i > stop {
            if i >= 0 && i < n {
                v.push(i as usize);
            }
            i += step;
        }
        v
    }
}
fn test(v: &Value, p: &Predicate) -> bool {
    match p {
        Predicate::Exists { path } => relative(v, path).is_some(),
        Predicate::Compare {
            path,
            operator,
            value,
        } => relative(v, path)
            .map(|a| compare(a, value, *operator))
            .unwrap_or(false),
    }
}
fn relative<'a>(v: &'a Value, p: &[String]) -> Option<&'a Value> {
    p.iter().try_fold(v, |x, k| x.get(k.as_str()))
}
fn compare(a: &Value, b: &Value, op: CompareOp) -> bool {
    match op {
        CompareOp::Eq => a == b,
        CompareOp::Ne => a != b,
        _ => {
            let ord = match (a, b) {
                (Value::Number(x), Value::Number(y)) => x
                    .as_f64()
                    .zip(y.as_f64())
                    .and_then(|(x, y)| x.partial_cmp(&y)),
                (Value::String(x), Value::String(y)) => x.partial_cmp(y),
                _ => None,
            };
            match (ord, op) {
                (Some(o), CompareOp::Lt) => o.is_lt(),
                (Some(o), CompareOp::Le) => !o.is_gt(),
                (Some(o), CompareOp::Gt) => o.is_gt(),
                (Some(o), CompareOp::Ge) => !o.is_lt(),
                _ => false,
            }
        }
    }
}
