//! Bounded, selective JSON projection over a streaming reader.
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_depth: usize,
    pub max_token_bytes: usize,
    pub max_input_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 128,
            max_token_bytes: 1 << 20,
            max_input_bytes: 64 << 20,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Key(String),
    Index(usize),
    AnyIndex,
}
#[derive(Clone, Debug)]
pub struct Selector {
    pub path: String,
    segments: Vec<Segment>,
}
impl Selector {
    /// Compile slash-separated paths. `*` selects every array element.
    pub fn compile(path: &str) -> Result<Self, String> {
        if !path.is_empty() && !path.starts_with('/') {
            return Err("selector must start with '/'".into());
        }
        let mut segments = Vec::new();
        for part in path.trim_start_matches('/').split('/') {
            if part.is_empty() {
                continue;
            }
            let decoded = part.replace("~1", "/").replace("~0", "~");
            segments.push(if decoded == "*" {
                Segment::AnyIndex
            } else if let Ok(i) = decoded.parse() {
                Segment::Index(i)
            } else {
                Segment::Key(decoded)
            });
        }
        Ok(Self {
            path: path.to_owned(),
            segments,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub path: String,
    pub offset: u64,
}
#[derive(Clone, Debug)]
pub struct Projection {
    pub values: HashMap<String, Value>,
    pub diagnostics: Vec<Diagnostic>,
    pub bytes_read: u64,
    pub peak_buffer_bytes: usize,
}
#[derive(Clone, Debug)]
pub struct ParseError {
    pub message: String,
    pub offset: u64,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}
impl std::error::Error for ParseError {}

struct Parser<R> {
    reader: R,
    look: Option<u8>,
    offset: u64,
    limits: Limits,
    peak: usize,
}
struct ParseState<'a> {
    selectors: &'a [Selector],
    values: HashMap<String, Value>,
    diagnostics: Vec<Diagnostic>,
    seen: Vec<bool>,
    duplicates: HashSet<String>,
}
impl<R: Read> Parser<R> {
    fn err(&self, message: impl Into<String>) -> ParseError {
        ParseError {
            message: message.into(),
            offset: self.offset,
        }
    }
    fn raw_byte(&mut self) -> Result<Option<u8>, ParseError> {
        let value = if let Some(byte) = self.look.take() {
            Some(byte)
        } else {
            let mut byte = [0];
            match self.reader.read(&mut byte) {
                Ok(0) => None,
                Ok(_) => Some(byte[0]),
                Err(e) => return Err(self.err(e.to_string())),
            }
        };
        if value.is_some() {
            self.offset += 1;
            if self.offset > self.limits.max_input_bytes as u64 {
                return Err(self.err("input limit exceeded"));
            }
        }
        Ok(value)
    }
    fn peek(&mut self) -> Result<Option<u8>, ParseError> {
        if self.look.is_none() {
            let mut b = [0];
            match self.reader.read(&mut b) {
                Ok(0) => {}
                Ok(_) => {
                    if self.offset >= self.limits.max_input_bytes as u64 {
                        return Err(self.err("input limit exceeded"));
                    }
                    self.look = Some(b[0]);
                    self.peak = self.peak.max(1);
                }
                Err(e) => return Err(self.err(e.to_string())),
            }
        }
        Ok(self.look)
    }
    fn byte(&mut self) -> Result<Option<u8>, ParseError> {
        self.raw_byte()
    }
    fn ws(&mut self) -> Result<(), ParseError> {
        while matches!(self.peek()?, Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.byte()?;
        }
        Ok(())
    }
    fn string(&mut self) -> Result<String, ParseError> {
        let start = self.offset;
        let mut bytes = vec![b'"'];
        self.peak = self.peak.max(bytes.len());
        loop {
            let c = self
                .byte()?
                .ok_or_else(|| self.err("unterminated string"))?;
            bytes.push(c);
            if bytes.len() > self.limits.max_token_bytes {
                return Err(self.err("token limit exceeded"));
            }
            if c == b'\\' {
                let e = self
                    .byte()?
                    .ok_or_else(|| self.err("unterminated escape"))?;
                bytes.push(e);
            } else if c == b'"' {
                break;
            }
        }
        self.peak = self.peak.max(bytes.len());
        serde_json::from_slice(&bytes).map_err(|e| ParseError {
            message: format!("invalid string: {e}"),
            offset: start,
        })
    }
    fn scalar(&mut self, first: u8) -> Result<Value, ParseError> {
        let mut bytes = vec![first];
        self.peak = self.peak.max(bytes.len());
        while let Some(c) = self.peek()? {
            if matches!(c, b',' | b']' | b'}' | b' ' | b'\n' | b'\r' | b'\t') {
                break;
            }
            bytes.push(self.byte()?.unwrap());
            if bytes.len() > self.limits.max_token_bytes {
                return Err(self.err("token limit exceeded"));
            }
        }
        self.peak = self.peak.max(bytes.len());
        serde_json::from_slice(&bytes).map_err(|e| self.err(format!("invalid scalar: {e}")))
    }
    fn parse_value(
        &mut self,
        state: &mut ParseState<'_>,
        path: &mut Vec<String>,
        depth: usize,
        capture: bool,
    ) -> Result<Option<Value>, ParseError> {
        if depth > self.limits.max_depth {
            return Err(self.err("maximum depth exceeded"));
        }
        self.ws()?;
        let first = self.byte()?.ok_or_else(|| self.err("expected value"))?;
        let value = match first {
            b'{' => {
                let mut selected = capture.then(Map::new);
                let mut keys = HashSet::new();
                self.ws()?;
                if self.peek()? != Some(b'}') {
                    loop {
                        self.ws()?;
                        if self.byte()? != Some(b'"') {
                            return Err(self.err("expected object key"));
                        }
                        let key = self.string()?;
                        if !keys.insert(key.clone()) {
                            let p = path_string(path);
                            if state.duplicates.insert(p.clone()) {
                                state.diagnostics.push(Diagnostic {
                                    kind: "duplicate_key".into(),
                                    path: p,
                                    offset: self.offset,
                                });
                            }
                        }
                        self.ws()?;
                        if self.byte()? != Some(b':') {
                            return Err(self.err("expected ':'"));
                        }
                        let child_capture = state
                            .selectors
                            .iter()
                            .any(|s| matches_next_key(s, path, &key));
                        path.push(key.clone());
                        let child = self.parse_value(state, path, depth + 1, child_capture)?;
                        path.pop();
                        if let (Some(map), Some(v)) = (&mut selected, child) {
                            map.insert(key, v);
                        }
                        self.ws()?;
                        match self.byte()? {
                            Some(b',') => continue,
                            Some(b'}') => break,
                            _ => return Err(self.err("expected ',' or '}'")),
                        }
                    }
                } else {
                    self.byte()?;
                }
                selected.map(Value::Object)
            }
            b'[' => {
                let mut selected = capture.then(Vec::new);
                let mut index = 0usize;
                self.ws()?;
                if self.peek()? != Some(b']') {
                    loop {
                        let child_capture = state
                            .selectors
                            .iter()
                            .any(|s| matches_next_index(s, path, index));
                        path.push(index.to_string());
                        let child = self.parse_value(state, path, depth + 1, child_capture)?;
                        path.pop();
                        if let (Some(array), Some(v)) = (&mut selected, child) {
                            array.push(v);
                        }
                        index += 1;
                        self.ws()?;
                        match self.byte()? {
                            Some(b',') => continue,
                            Some(b']') => break,
                            _ => return Err(self.err("expected ',' or ']'")),
                        }
                    }
                } else {
                    self.byte()?;
                }
                selected.map(Value::Array)
            }
            b'"' => {
                let v = Value::String(self.string()?);
                capture.then_some(v)
            }
            b => {
                let v = self.scalar(b)?;
                capture.then_some(v)
            }
        };
        if let Some(v) = &value {
            for (i, s) in state.selectors.iter().enumerate() {
                if s.segments.len() == path.len() && selector_matches(&s.segments, path) {
                    if s.segments
                        .iter()
                        .any(|segment| matches!(segment, Segment::AnyIndex))
                    {
                        let matches = state
                            .values
                            .entry(s.path.clone())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if let Value::Array(items) = matches {
                            items.push(v.clone());
                        }
                    } else {
                        state.values.insert(s.path.clone(), v.clone());
                    }
                    state.seen[i] = true;
                }
            }
        }
        Ok(value)
    }
}
fn matches_next_key(s: &Selector, path: &[String], key: &str) -> bool {
    s.segments.len() > path.len()
        && prefix_matches(&s.segments, path)
        && matches!(&s.segments[path.len()],Segment::Key(k) if k==key)
}
fn matches_next_index(s: &Selector, path: &[String], index: usize) -> bool {
    s.segments.len() > path.len()
        && prefix_matches(&s.segments, path)
        && matches!(&s.segments[path.len()], Segment::AnyIndex)
        || s.segments.len() > path.len()
            && prefix_matches(&s.segments, path)
            && matches!(&s.segments[path.len()],Segment::Index(i) if *i==index)
}
fn prefix_matches(s: &[Segment], path: &[String]) -> bool {
    s.iter().zip(path).all(|(a, b)| match a {
        Segment::Key(k) => k == b,
        Segment::Index(i) => b.parse::<usize>().ok() == Some(*i),
        Segment::AnyIndex => b.parse::<usize>().is_ok(),
    })
}
fn selector_matches(s: &[Segment], p: &[String]) -> bool {
    s.len() == p.len() && prefix_matches(s, p)
}
fn path_string(path: &[String]) -> String {
    if path.is_empty() {
        "/".into()
    } else {
        format!("/{}", path.join("/"))
    }
}

pub fn project<R: Read>(
    reader: R,
    selectors: &[Selector],
    limits: Limits,
) -> Result<Projection, ParseError> {
    let mut p = Parser {
        reader,
        look: None,
        offset: 0,
        limits,
        peak: 0,
    };
    let mut state = ParseState {
        selectors,
        values: HashMap::new(),
        diagnostics: Vec::new(),
        seen: vec![false; selectors.len()],
        duplicates: HashSet::new(),
    };
    p.parse_value(&mut state, &mut Vec::new(), 0, true)?;
    p.ws()?;
    if p.peek()?.is_some() {
        return Err(p.err("trailing data"));
    }
    for (i, s) in selectors.iter().enumerate() {
        if !state.seen[i] {
            state.diagnostics.push(Diagnostic {
                kind: "missing_path".into(),
                path: s.path.clone(),
                offset: p.offset,
            });
        }
    }
    Ok(Projection {
        values: state.values,
        diagnostics: state.diagnostics,
        bytes_read: p.offset,
        peak_buffer_bytes: p.peak,
    })
}
pub fn project_bytes(
    data: &[u8],
    selectors: &[Selector],
    limits: Limits,
) -> Result<Projection, ParseError> {
    project(data, selectors, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projects_selected_values_and_reports_diagnostics() {
        let selectors = vec![
            Selector::compile("/a").unwrap(),
            Selector::compile("/items/*/x").unwrap(),
            Selector::compile("/gone").unwrap(),
        ];
        let result = project_bytes(
            br#"{"a":null,"items":[{"x":2,"skip":[1,2]},{"x":true}],"a":1}"#,
            &selectors,
            Limits::default(),
        )
        .unwrap();
        assert_eq!(result.values["/a"], serde_json::json!(1));
        assert_eq!(result.values["/items/*/x"], serde_json::json!([2, true]));
        assert!(result.diagnostics.iter().any(|d| d.kind == "duplicate_key"));
        assert!(result.diagnostics.iter().any(|d| d.kind == "missing_path"));
    }
    #[test]
    fn enforces_limits_including_skipped_tokens() {
        let selectors = [Selector::compile("/x").unwrap()];
        let limits = Limits {
            max_token_bytes: 4,
            ..Limits::default()
        };
        assert!(project_bytes(br#"{"skip":"abcdef"}"#, &selectors, limits).is_err());
        let limits = Limits {
            max_depth: 1,
            ..Limits::default()
        };
        assert!(project_bytes(br#"{"x":{"y":1}}"#, &selectors, limits).is_err());
    }
}
