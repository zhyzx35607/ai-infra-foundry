use serde_json::Value;
use std::{
    fmt,
    io::{Cursor, Read},
};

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
fn err(code: &'static str, message: impl Into<String>, offset: usize) -> Diagnostic {
    Diagnostic {
        code,
        message: message.into(),
        offset,
    }
}
#[derive(Debug, Clone, Copy)]
pub enum Compare {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Debug, Clone)]
pub enum Selector {
    Child(String),
    Index(usize),
    Wildcard,
    RecursiveChild(String),
    RecursiveWildcard,
    Filter(String, Compare, Value),
}
#[derive(Debug, Clone, Default)]
pub struct Ast {
    pub selectors: Vec<Selector>,
}
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_depth: usize,
    pub max_matches: usize,
    pub max_input_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 256,
            max_matches: 100_000,
            max_input_bytes: 64 * 1024 * 1024,
        }
    }
}
pub fn parse(s: &str) -> Result<Ast, Diagnostic> {
    let b = s.as_bytes();
    if b.first() != Some(&b'$') {
        return Err(err("SYNTAX", "expression must start with '$'", 0));
    }
    let (mut i, mut a) = (1, Ast::default());
    while i < b.len() {
        if b[i] == b'.' {
            i += 1;
            let r = if b.get(i) == Some(&b'.') {
                i += 1;
                true
            } else {
                false
            };
            if b.get(i) == Some(&b'*') {
                i += 1;
                a.selectors.push(if r {
                    Selector::RecursiveWildcard
                } else {
                    Selector::Wildcard
                })
            } else {
                let st = i;
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
                {
                    i += 1
                }
                if i == st {
                    return Err(err("SYNTAX", "expected property after dot", i));
                }
                let k = s[st..i].into();
                a.selectors.push(if r {
                    Selector::RecursiveChild(k)
                } else {
                    Selector::Child(k)
                })
            }
        } else if b[i] == b'[' {
            let st = i;
            i += 1;
            match b.get(i) {
                Some(b'*') => {
                    i += 1;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                    a.selectors.push(Selector::Wildcard)
                }
                Some(q @ (b'\'' | b'"')) => {
                    let q = *q;
                    i += 1;
                    let ks = i;
                    while i < b.len() && b[i] != q {
                        if b[i] == b'\\' {
                            return Err(err(
                                "UNSUPPORTED",
                                "escaped property names are unsupported",
                                i,
                            ));
                        }
                        i += 1
                    }
                    if i == b.len() {
                        return Err(err("SYNTAX", "unterminated property", st));
                    }
                    let k = s[ks..i].into();
                    i += 1;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                    a.selectors.push(Selector::Child(k))
                }
                Some(b'?') if b.get(i + 1) == Some(&b'(') => {
                    i += 2;
                    let fs = i;
                    while i < b.len() && b[i] != b')' {
                        i += 1
                    }
                    if i == b.len() {
                        return Err(err("SYNTAX", "unterminated filter", st));
                    }
                    a.selectors.push(parse_filter(s[fs..i].trim(), fs)?);
                    i += 1;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1
                }
                Some(c) if c.is_ascii_digit() => {
                    let stn = i;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1
                    }
                    let n = s[stn..i]
                        .parse()
                        .map_err(|_| err("SYNTAX", "invalid index", stn))?;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                    a.selectors.push(Selector::Index(n))
                }
                _ => return Err(err("UNSUPPORTED", "unsupported bracket expression", st)),
            }
        } else {
            return Err(err("UNSUPPORTED", "unsupported JSONPath expression", i));
        }
    }
    Ok(a)
}
fn parse_filter(s: &str, off: usize) -> Result<Selector, Diagnostic> {
    let s = s
        .strip_prefix("@.")
        .ok_or_else(|| err("UNSUPPORTED", "filter must use a direct property", off))?;
    for (sym, op) in [
        (">=", Compare::Ge),
        ("<=", Compare::Le),
        ("==", Compare::Eq),
        ("!=", Compare::Ne),
        (">", Compare::Gt),
        ("<", Compare::Lt),
    ] {
        if let Some(p) = s.find(sym) {
            let k = s[..p].trim();
            if k.is_empty()
                || !k
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            {
                return Err(err(
                    "UNSUPPORTED",
                    "filter property must be a simple name",
                    off,
                ));
            }
            let v: Value = serde_json::from_str(s[p + sym.len()..].trim()).map_err(|_| {
                err(
                    "UNSUPPORTED",
                    "filter expects a JSON scalar",
                    off + p + sym.len(),
                )
            })?;
            if v.is_array() || v.is_object() {
                return Err(err("UNSUPPORTED", "filter expects a JSON scalar", off));
            }
            return Ok(Selector::Filter(k.into(), op, v));
        }
    }
    Err(err("UNSUPPORTED", "unsupported filter expression", off))
}
#[derive(Debug, Clone)]
pub struct Match {
    pub value: Value,
    pub start: usize,
    pub end: usize,
}
#[derive(Debug)]
struct Node {
    start: usize,
    end: usize,
    key: Option<String>,
    index: Option<usize>,
    children: Vec<usize>,
}
struct Scanner<'a> {
    b: &'a [u8],
    i: usize,
    nodes: Vec<Node>,
    max_depth: usize,
}
impl Scanner<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1
        }
    }
    fn string(&mut self) -> Result<String, Diagnostic> {
        let st = self.i;
        self.i += 1;
        while self.i < self.b.len() {
            if self.b[self.i] == b'\\' {
                self.i += 2;
                continue;
            }
            if self.b[self.i] == b'"' {
                self.i += 1;
                return serde_json::from_slice(&self.b[st..self.i])
                    .map_err(|e| err("JSON", e.to_string(), st));
            }
            self.i += 1
        }
        Err(err("JSON", "unterminated string", st))
    }
    fn value(
        &mut self,
        parent: Option<usize>,
        key: Option<String>,
        index: Option<usize>,
        depth: usize,
    ) -> Result<usize, Diagnostic> {
        self.ws();
        let st = self.i;
        if depth > self.max_depth {
            return Err(err(
                "DEPTH_LIMIT",
                "document depth exceeds configured limit",
                st,
            ));
        }
        let id = self.nodes.len();
        self.nodes.push(Node {
            start: st,
            end: st,
            key,
            index,
            children: Vec::new(),
        });
        if let Some(p) = parent {
            self.nodes[p].children.push(id)
        }
        match self.b.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                self.ws();
                if self.b.get(self.i) != Some(&b'}') {
                    loop {
                        self.ws();
                        if self.b.get(self.i) != Some(&b'"') {
                            return Err(err("JSON", "expected object key", self.i));
                        }
                        let k = self.string()?;
                        self.ws();
                        if self.b.get(self.i) != Some(&b':') {
                            return Err(err("JSON", "expected ':'", self.i));
                        }
                        self.i += 1;
                        self.value(Some(id), Some(k), None, depth + 1)?;
                        self.ws();
                        match self.b.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b'}') => break,
                            _ => return Err(err("JSON", "expected ',' or '}'", self.i)),
                        }
                    }
                }
                if self.b.get(self.i) != Some(&b'}') {
                    return Err(err("JSON", "expected '}'", self.i));
                }
                self.i += 1
            }
            Some(b'[') => {
                self.i += 1;
                self.ws();
                let mut n = 0;
                if self.b.get(self.i) != Some(&b']') {
                    loop {
                        self.value(Some(id), None, Some(n), depth + 1)?;
                        n += 1;
                        self.ws();
                        match self.b.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b']') => break,
                            _ => return Err(err("JSON", "expected ',' or ']'", self.i)),
                        }
                    }
                }
                if self.b.get(self.i) != Some(&b']') {
                    return Err(err("JSON", "expected ']'", self.i));
                }
                self.i += 1
            }
            Some(b'"') => {
                self.string()?;
            }
            Some(_) => {
                while self.i < self.b.len()
                    && !matches!(self.b[self.i], b',' | b']' | b'}')
                    && !self.b[self.i].is_ascii_whitespace()
                {
                    self.i += 1
                }
                if self.i == st {
                    return Err(err("JSON", "expected value", st));
                }
                let _: Value = serde_json::from_slice(&self.b[st..self.i])
                    .map_err(|e| err("JSON", e.to_string(), st))?;
            }
            None => return Err(err("JSON", "expected value", st)),
        }
        self.nodes[id].end = self.i;
        Ok(id)
    }
}
fn compare(a: &Value, op: Compare, b: &Value) -> bool {
    let ord = match (a, b) {
        (Value::Number(x), Value::Number(y)) => x
            .as_f64()
            .zip(y.as_f64())
            .and_then(|(x, y)| x.partial_cmp(&y)),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        _ => None,
    };
    if let Some(o) = ord {
        return match op {
            Compare::Eq => o.is_eq(),
            Compare::Ne => !o.is_eq(),
            Compare::Gt => o.is_gt(),
            Compare::Ge => !o.is_lt(),
            Compare::Lt => o.is_lt(),
            Compare::Le => !o.is_gt(),
        };
    }
    match op {
        Compare::Eq => a == b,
        Compare::Ne => a != b,
        _ => false,
    }
}
pub fn evaluate<R: Read>(reader: R, ast: &Ast, limits: &Limits) -> Result<Vec<Match>, Diagnostic> {
    let mut b = Vec::new();
    reader
        .take(limits.max_input_bytes as u64 + 1)
        .read_to_end(&mut b)
        .map_err(|e| err("IO", e.to_string(), 0))?;
    if b.len() > limits.max_input_bytes {
        return Err(err(
            "INPUT_LIMIT",
            "input exceeds configured byte limit",
            limits.max_input_bytes,
        ));
    }
    let _text = std::str::from_utf8(&b).map_err(|e| err("JSON", e.to_string(), e.valid_up_to()))?;
    let mut scan = Scanner {
        b: &b,
        i: 0,
        nodes: Vec::new(),
        max_depth: limits.max_depth,
    };
    let root = scan.value(None, None, None, 0)?;
    scan.ws();
    if scan.i != b.len() {
        return Err(err("JSON", "trailing characters", scan.i));
    }
    let nodes = scan.nodes;
    let mut found = vec![root];
    for s in &ast.selectors {
        let mut next = Vec::new();
        for id in found {
            let n = &nodes[id];
            match s {
                Selector::Child(k) => next.extend(
                    n.children
                        .iter()
                        .copied()
                        .filter(|c| nodes[*c].key.as_deref() == Some(k)),
                ),
                Selector::Index(i) => next.extend(
                    n.children
                        .iter()
                        .copied()
                        .filter(|c| nodes[*c].index == Some(*i)),
                ),
                Selector::Wildcard => next.extend(n.children.iter().copied()),
                Selector::RecursiveChild(k) => recursive(id, Some(k), &nodes, &mut next),
                Selector::RecursiveWildcard => recursive(id, None, &nodes, &mut next),
                Selector::Filter(k, op, e) => {
                    for c in &n.children {
                        if let Some(prop) = nodes[*c]
                            .children
                            .iter()
                            .find(|p| nodes[**p].key.as_deref() == Some(k))
                        {
                            let got: Value =
                                serde_json::from_slice(&b[nodes[*prop].start..nodes[*prop].end])
                                    .map_err(|x| err("JSON", x.to_string(), nodes[*prop].start))?;
                            if compare(&got, *op, e) {
                                next.push(*c)
                            }
                        }
                    }
                }
            }
            if next.len() > limits.max_matches {
                return Err(err(
                    "MATCH_LIMIT",
                    "match count exceeds configured limit",
                    n.start,
                ));
            }
        }
        found = next
    }
    found
        .into_iter()
        .map(|id| {
            let n = &nodes[id];
            let value = serde_json::from_slice(&b[n.start..n.end])
                .map_err(|e| err("JSON", e.to_string(), n.start))?;
            Ok(Match {
                value,
                start: n.start,
                end: n.end,
            })
        })
        .collect()
}
fn recursive(id: usize, key: Option<&str>, nodes: &[Node], out: &mut Vec<usize>) {
    for c in &nodes[id].children {
        if key.is_none() || nodes[*c].key.as_deref() == key {
            out.push(*c)
        }
        recursive(*c, key, nodes, out)
    }
}
pub fn evaluate_text(input: &str, ast: &Ast, limits: &Limits) -> Result<Vec<Match>, Diagnostic> {
    evaluate(Cursor::new(input.as_bytes()), ast, limits)
}
pub fn materializing_reference(
    input: &str,
    ast: &Ast,
    _limits: &Limits,
) -> Result<Vec<Value>, Diagnostic> {
    let root: Value = serde_json::from_str(input)
        .map_err(|e| err("JSON", e.to_string(), e.column().saturating_sub(1)))?;
    let mut vals = vec![root];
    for s in &ast.selectors {
        let mut next = Vec::new();
        for v in vals {
            match s {
                Selector::Child(k) => {
                    if let Some(x) = v.get(k) {
                        next.push(x.clone())
                    }
                }
                Selector::Index(i) => {
                    if let Some(x) = v.get(*i) {
                        next.push(x.clone())
                    }
                }
                Selector::Wildcard => match v {
                    Value::Array(a) => next.extend(a),
                    Value::Object(o) => next.extend(o.into_values()),
                    _ => {}
                },
                Selector::Filter(k, op, e) => {
                    if let Value::Array(a) = v {
                        next.extend(
                            a.into_iter()
                                .filter(|x| x.get(k).is_some_and(|x| compare(x, *op, e))),
                        )
                    }
                }
                Selector::RecursiveChild(k) => ref_rec(v, Some(k), &mut next),
                Selector::RecursiveWildcard => ref_rec(v, None, &mut next),
            }
        }
        vals = next
    }
    Ok(vals)
}
fn ref_rec(v: Value, key: Option<&str>, out: &mut Vec<Value>) {
    match v {
        Value::Array(a) => {
            for x in a {
                if key.is_none() {
                    out.push(x.clone())
                }
                ref_rec(x, key, out)
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                if key.is_none() || key == Some(k.as_str()) {
                    out.push(x.clone())
                }
                ref_rec(x, key, out)
            }
        }
        _ => {}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selectors_filters_recursive_spans_and_reference() {
        let s = r#"{ "root":{"items":[{"n":1},{"n":7}]},"other":{"items":[]} }"#;
        let a = parse("$.root.items[?(@.n >= 7)].n").unwrap();
        let m = evaluate_text(s, &a, &Limits::default()).unwrap();
        assert_eq!(m[0].value, 7);
        assert_eq!(&s[m[0].start..m[0].end], "7");
        assert_eq!(
            materializing_reference(s, &a, &Limits::default()).unwrap(),
            vec![m[0].value.clone()]
        );
        assert_eq!(
            evaluate_text(s, &parse("$..items").unwrap(), &Limits::default())
                .unwrap()
                .len(),
            2
        );
        let container = evaluate_text(s, &parse("$.root.items[0]").unwrap(), &Limits::default())
            .unwrap()
            .remove(0);
        assert_eq!(&s[container.start..container.end], r#"{"n":1}"#);
    }
}
