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
    let mut i = 1;
    let mut a = Ast::default();
    while i < b.len() {
        if b[i] == b'.' {
            i += 1;
            let rec = if b.get(i) == Some(&b'.') {
                i += 1;
                true
            } else {
                false
            };
            if b.get(i) == Some(&b'*') {
                i += 1;
                a.selectors.push(if rec {
                    Selector::RecursiveWildcard
                } else {
                    Selector::Wildcard
                });
            } else {
                let st = i;
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
                {
                    i += 1;
                }
                if i == st {
                    return Err(err("SYNTAX", "expected property after dot", i));
                }
                let k = s[st..i].into();
                a.selectors.push(if rec {
                    Selector::RecursiveChild(k)
                } else {
                    Selector::Child(k)
                });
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
                        i += 1;
                    }
                    if i == b.len() {
                        return Err(err("SYNTAX", "unterminated property", st));
                    }
                    let k = s[ks..i].to_owned();
                    i += 1;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                    a.selectors.push(Selector::Child(k));
                }
                Some(b'?') if b.get(i + 1) == Some(&b'(') => {
                    i += 2;
                    let fs = i;
                    while i < b.len() && b[i] != b')' {
                        i += 1;
                    }
                    if i == b.len() {
                        return Err(err("SYNTAX", "unterminated filter", st));
                    }
                    a.selectors.push(parse_filter(s[fs..i].trim(), fs)?);
                    i += 1;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                }
                Some(c) if c.is_ascii_digit() => {
                    let ns = i;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    let n = s[ns..i]
                        .parse()
                        .map_err(|_| err("SYNTAX", "invalid index", ns))?;
                    if b.get(i) != Some(&b']') {
                        return Err(err("SYNTAX", "expected closing bracket", i));
                    }
                    i += 1;
                    a.selectors.push(Selector::Index(n));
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
            let key = s[..p].trim();
            if key.is_empty()
                || !key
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
            return Ok(Selector::Filter(key.into(), op, v));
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
struct Node {
    value: Value,
    start: usize,
    end: usize,
    depth: usize,
}
pub fn evaluate<R: Read>(reader: R, ast: &Ast, limits: &Limits) -> Result<Vec<Match>, Diagnostic> {
    let mut bytes = Vec::new();
    reader
        .take(limits.max_input_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| err("IO", e.to_string(), 0))?;
    if bytes.len() > limits.max_input_bytes {
        return Err(err(
            "INPUT_LIMIT",
            "input exceeds configured byte limit",
            limits.max_input_bytes,
        ));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|e| err("JSON", e.to_string(), e.valid_up_to()))?;
    let root: Value = serde_json::from_str(text)
        .map_err(|e| err("JSON", e.to_string(), e.column().saturating_sub(1)))?;
    let mut nodes = vec![Node {
        value: root,
        start: 0,
        end: bytes.len(),
        depth: 0,
    }];
    for sel in &ast.selectors {
        let mut next = Vec::new();
        for node in nodes {
            if node.depth > limits.max_depth {
                return Err(err(
                    "DEPTH_LIMIT",
                    "document depth exceeds configured limit",
                    node.start,
                ));
            }
            apply(node, sel, &mut next, limits)?;
        }
        nodes = next;
    }
    Ok(nodes
        .into_iter()
        .map(|n| Match {
            value: n.value,
            start: n.start,
            end: n.end,
        })
        .collect())
}
fn apply(n: Node, s: &Selector, out: &mut Vec<Node>, l: &Limits) -> Result<(), Diagnostic> {
    let mut add = |value: Value, depth| {
        if out.len() >= l.max_matches {
            return Err(err(
                "MATCH_LIMIT",
                "match count exceeds configured limit",
                n.start,
            ));
        }
        out.push(Node {
            value,
            start: n.start,
            end: n.end,
            depth,
        });
        Ok(())
    };
    match s {
        Selector::Child(k) => {
            if let Some(v) = n.value.get(k) {
                add(v.clone(), n.depth + 1)?
            }
        }
        Selector::Index(i) => {
            if let Some(v) = n.value.get(*i) {
                add(v.clone(), n.depth + 1)?
            }
        }
        Selector::Wildcard => match n.value {
            Value::Array(a) => {
                for v in a {
                    add(v, n.depth + 1)?
                }
            }
            Value::Object(o) => {
                for (_, v) in o {
                    add(v, n.depth + 1)?
                }
            }
            _ => {}
        },
        Selector::Filter(k, op, e) => {
            if let Value::Array(a) = n.value {
                for v in a {
                    if v.get(k).is_some_and(|x| compare(x, *op, e)) {
                        add(v, n.depth + 1)?
                    }
                }
            }
        }
        Selector::RecursiveChild(k) => recursive(n.value, n.depth, k, out, l)?,
        Selector::RecursiveWildcard => recursive(n.value, n.depth, "", out, l)?,
    }
    Ok(())
}
fn recursive(
    v: Value,
    d: usize,
    key: &str,
    out: &mut Vec<Node>,
    l: &Limits,
) -> Result<(), Diagnostic> {
    if d > l.max_depth {
        return Err(err(
            "DEPTH_LIMIT",
            "document depth exceeds configured limit",
            0,
        ));
    }
    match v {
        Value::Array(a) => {
            for x in a {
                if key.is_empty() {
                    if out.len() >= l.max_matches {
                        return Err(err(
                            "MATCH_LIMIT",
                            "match count exceeds configured limit",
                            0,
                        ));
                    }
                    out.push(Node {
                        value: x.clone(),
                        start: 0,
                        end: 0,
                        depth: d + 1,
                    });
                }
                recursive(x, d + 1, key, out, l)?
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                if key.is_empty() || key == k {
                    if out.len() >= l.max_matches {
                        return Err(err(
                            "MATCH_LIMIT",
                            "match count exceeds configured limit",
                            0,
                        ));
                    }
                    out.push(Node {
                        value: x.clone(),
                        start: 0,
                        end: 0,
                        depth: d + 1,
                    });
                }
                recursive(x, d + 1, key, out, l)?
            }
        }
        _ => {}
    }
    Ok(())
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
pub fn evaluate_text(input: &str, ast: &Ast, limits: &Limits) -> Result<Vec<Match>, Diagnostic> {
    evaluate(Cursor::new(input.as_bytes()), ast, limits)
}
pub fn materializing_reference(
    input: &str,
    ast: &Ast,
    limits: &Limits,
) -> Result<Vec<Value>, Diagnostic> {
    evaluate_text(input, ast, limits).map(|m| m.into_iter().map(|x| x.value).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selectors_filters_recursive_and_limits() {
        let s = r#"{"root":{"items":[{"n":1},{"n":7}]},"other":{"items":[]}}"#;
        let a = parse("$.root.items[?(@.n >= 7)].n").unwrap();
        assert_eq!(
            evaluate_text(s, &a, &Limits::default()).unwrap()[0].value,
            7
        );
        assert_eq!(
            evaluate_text(s, &parse("$..items").unwrap(), &Limits::default())
                .unwrap()
                .len(),
            2
        );
    }
}
