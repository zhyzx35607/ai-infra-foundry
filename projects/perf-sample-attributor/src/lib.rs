use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;

const MAX_LINE: usize = 1 << 20;
const MAX_FRAMES: usize = 256;
const MAX_TEXT: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool,
    Number(u64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}
struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    nodes: usize,
}
impl<'a> Parser<'a> {
    fn parse(s: &'a str) -> Result<Json, String> {
        let mut p = Self {
            b: s.as_bytes(),
            i: 0,
            nodes: 0,
        };
        let j = p.value(0)?;
        p.ws();
        if p.i != p.b.len() {
            return Err("trailing data".into());
        }
        Ok(j)
    }
    fn ws(&mut self) {
        while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1
        }
    }
    fn value(&mut self, d: usize) -> Result<Json, String> {
        self.ws();
        self.nodes += 1;
        if self.nodes > 100_000 || d > 32 {
            return Err("JSON structure limit".into());
        }
        match self.b.get(self.i).copied() {
            Some(b'{') => self.object(d + 1),
            Some(b'[') => self.array(d + 1),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') => {
                self.word(b"true")?;
                Ok(Json::Bool)
            }
            Some(b'f') => {
                self.word(b"false")?;
                Ok(Json::Bool)
            }
            Some(b'n') => {
                self.word(b"null")?;
                Ok(Json::Null)
            }
            Some(b'0'..=b'9') => self.number().map(Json::Number),
            _ => Err("invalid JSON value".into()),
        }
    }
    fn word(&mut self, w: &[u8]) -> Result<(), String> {
        if self.b.get(self.i..self.i + w.len()) == Some(w) {
            self.i += w.len();
            Ok(())
        } else {
            Err("invalid JSON literal".into())
        }
    }
    fn number(&mut self) -> Result<u64, String> {
        let a = self.i;
        while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1
        }
        std::str::from_utf8(&self.b[a..self.i])
            .unwrap()
            .parse()
            .map_err(|_| "integer overflow".into())
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        while let Some(&b) = self.b.get(self.i) {
            self.i += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let x = *self.b.get(self.i).ok_or("truncated escape")?;
                    self.i += 1;
                    match x {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'/' => out.push('/'),
                        _ => return Err("unsupported escape".into()),
                    }
                }
                0..=31 => return Err("control byte in string".into()),
                _ if b < 128 => out.push(b as char),
                _ => out.push('�'),
            }
        }
        Err("unterminated string".into())
    }
    fn array(&mut self, d: usize) -> Result<Json, String> {
        self.i += 1;
        let mut a = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Ok(Json::Array(a));
        }
        loop {
            a.push(self.value(d)?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected comma or ]".into()),
            }
        }
        Ok(Json::Array(a))
    }
    fn object(&mut self, d: usize) -> Result<Json, String> {
        self.i += 1;
        let mut o = BTreeMap::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(Json::Object(o));
        }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') {
                return Err("expected key".into());
            }
            let k = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return Err("expected colon".into());
            }
            self.i += 1;
            let v = self.value(d)?;
            if o.insert(k, v).is_some() {
                return Err("duplicate object key".into());
            }
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected comma or }".into()),
            }
        }
        Ok(Json::Object(o))
    }
}
fn field<'a>(j: &'a Json, k: &str) -> Option<&'a Json> {
    if let Json::Object(o) = j {
        o.get(k)
    } else {
        None
    }
}
fn n(j: &Json, k: &str) -> Option<u64> {
    if let Some(Json::Number(x)) = field(j, k) {
        Some(*x)
    } else {
        None
    }
}
fn s<'a>(j: &'a Json, k: &str) -> Option<&'a str> {
    if let Some(Json::String(x)) = field(j, k) {
        Some(x)
    } else {
        None
    }
}
fn arr<'a>(j: &'a Json, k: &str) -> Option<&'a [Json]> {
    if let Some(Json::Array(a)) = field(j, k) {
        Some(a)
    } else {
        None
    }
}
fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c < ' ' => o.push(' '),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_record_bytes: usize,
    pub max_records: usize,
    pub max_frames: usize,
    pub max_timestamp: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_record_bytes: MAX_LINE,
            max_records: 1_000_000,
            max_frames: MAX_FRAMES,
            max_timestamp: u64::MAX,
        }
    }
}
#[derive(Clone, Debug)]
pub struct SymbolMap {
    symbols: HashMap<(String, u64), String>,
}
impl SymbolMap {
    pub fn new() -> Self {
        Self {
            symbols: HashMap::new(),
        }
    }
    pub fn insert(&mut self, module: impl Into<String>, address: u64, name: impl Into<String>) {
        self.symbols.insert((module.into(), address), name.into());
    }
    fn resolve(&self, module: &str, address: u64) -> Option<&str> {
        self.symbols
            .get(&(module.to_owned(), address))
            .map(String::as_str)
    }
}
impl Default for SymbolMap {
    fn default() -> Self {
        Self::new()
    }
}
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub recover: bool,
    pub limits: Limits,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub code: String,
    pub message: String,
}
#[derive(Clone, Debug, Default)]
pub struct Interval {
    pub start: u64,
    pub end: u64,
    pub samples: u64,
    pub lost: u64,
    pub unmapped: u64,
    pub confidence: String,
}
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub folded: BTreeMap<String, u64>,
    pub samples: u64,
    pub lost: u64,
    pub unmapped: u64,
    pub missing_symbols: u64,
    pub diagnostics: Vec<Diagnostic>,
    pub intervals: Vec<Interval>,
}
impl Report {
    pub fn folded_text(&self) -> String {
        self.folded
            .iter()
            .map(|(k, v)| format!("{k} {v}\n"))
            .collect()
    }
    pub fn diagnostics_json(&self) -> String {
        let ds = self
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "{{\"line\":{},\"code\":{},\"message\":{}}}",
                    d.line,
                    quote(&d.code),
                    quote(&d.message)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let ints=self.intervals.iter().map(|i|format!("{{\"start\":{},\"end\":{},\"samples\":{},\"lost\":{},\"unmapped\":{},\"confidence\":{}}}",i.start,i.end,i.samples,i.lost,i.unmapped,quote(&i.confidence))).collect::<Vec<_>>().join(",");
        format!("{{\"version\":1,\"samples\":{},\"lost\":{},\"unmapped\":{},\"missing_symbols\":{},\"conserved\":{},\"diagnostics\":[{}],\"intervals\":[{}]}}",self.samples,self.lost,self.unmapped,self.missing_symbols,self.samples+self.lost,ds,ints)
    }
}

pub fn parse_symbol_map<R: BufRead>(reader: R) -> Result<SymbolMap, String> {
    let mut map = SymbolMap::new();
    for (i, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p = line
            .splitn(3, char::is_whitespace)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>();
        if p.len() != 3 {
            return Err(format!(
                "symbol map line {} must be MODULE ADDRESS NAME",
                i + 1
            ));
        }
        let addr = if let Some(x) = p[1].strip_prefix("0x") {
            u64::from_str_radix(x, 16)
        } else {
            p[1].parse()
        }
        .map_err(|_| format!("invalid address on symbol map line {}", i + 1))?;
        map.insert(p[0], addr, p[2]);
    }
    Ok(map)
}

pub fn analyze<R: BufRead>(reader: R, symbols: &SymbolMap, options: &Options) -> Report {
    let mut report = Report::default();
    let mut processes = HashMap::<u64, String>::new();
    let mut threads = HashMap::<u64, u64>::new();
    let mut last_ts = None::<u64>;
    let mut last_sample = None::<u64>;
    let mut interval = Interval::default();
    let finalize = |r: &mut Report, i: &mut Interval| {
        if i.samples + i.lost > 0 {
            i.confidence = if i.lost == 0 && i.unmapped == 0 {
                "high"
            } else if i.samples == 0 {
                "none"
            } else {
                "degraded"
            }
            .into();
            r.intervals.push(i.clone());
        }
        *i = Interval::default();
    };
    for (zero, line) in reader.split(b'\n').enumerate() {
        let line = match line {
            Ok(v) => v,
            Err(_) => {
                diag(
                    &mut report,
                    zero + 1,
                    "read_error",
                    "failed reading input line",
                );
                continue;
            }
        };
        let ln = zero + 1;
        if line.len() > options.limits.max_record_bytes.min(MAX_LINE) {
            diag(
                &mut report,
                ln,
                "record_too_large",
                "record exceeds byte limit",
            );
            if !options.recover {
                break;
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if report.diagnostics.len() + report.samples as usize + report.lost as usize
            >= options.limits.max_records
        {
            diag(
                &mut report,
                ln,
                "record_limit",
                "record count exceeds configured limit",
            );
            break;
        }
        let text = match std::str::from_utf8(&line) {
            Ok(x) => x,
            Err(_) => {
                diag(&mut report, ln, "invalid_utf8", "record is not UTF-8");
                if !options.recover {
                    break;
                }
                continue;
            }
        };
        let event = match Parser::parse(text) {
            Ok(x) => x,
            Err(e) => {
                diag(&mut report, ln, "malformed_json", &e);
                if !options.recover {
                    break;
                }
                continue;
            }
        };
        if n(&event, "version") != Some(1) {
            diag(
                &mut report,
                ln,
                "unsupported_version",
                "record version must be 1",
            );
            if !options.recover {
                break;
            }
            continue;
        }
        let ts = match n(&event, "ts") {
            Some(x) if x <= options.limits.max_timestamp => x,
            _ => {
                diag(
                    &mut report,
                    ln,
                    "invalid_timestamp",
                    "timestamp is missing or outside bounds",
                );
                if !options.recover {
                    break;
                }
                continue;
            }
        };
        if let Some(prev) = last_ts {
            if ts < prev {
                finalize(&mut report, &mut interval);
                diag(
                    &mut report,
                    ln,
                    "clock_discontinuity",
                    "timestamp moved backwards; interval split",
                );
                last_sample = None;
            } else if ts - prev > 1_000_000_000 {
                finalize(&mut report, &mut interval);
                diag(
                    &mut report,
                    ln,
                    "clock_gap",
                    "timestamp gap exceeds one second; interval split",
                );
                last_sample = None;
            }
        }
        last_ts = Some(ts);
        if interval.samples + interval.lost == 0 {
            interval.start = ts;
        }
        interval.end = ts;
        match s(&event, "type").unwrap_or("") {
            "process" => {
                let pid = n(&event, "pid");
                let comm = s(&event, "name");
                if let (Some(pid), Some(comm)) = (pid, comm) {
                    if comm.len() <= MAX_TEXT {
                        processes.insert(pid, comm.into());
                    } else {
                        diag(
                            &mut report,
                            ln,
                            "metadata_too_large",
                            "process name exceeds bound",
                        );
                    }
                } else {
                    diag(
                        &mut report,
                        ln,
                        "invalid_process",
                        "process record requires pid and name",
                    );
                }
            }
            "thread" => {
                if let (Some(tid), Some(pid)) = (n(&event, "tid"), n(&event, "pid")) {
                    threads.insert(tid, pid);
                } else {
                    diag(
                        &mut report,
                        ln,
                        "invalid_thread",
                        "thread record requires tid and pid",
                    );
                }
            }
            "lost" => {
                let count = n(&event, "count").unwrap_or(0);
                if count == 0 {
                    diag(
                        &mut report,
                        ln,
                        "invalid_lost_count",
                        "lost count must be positive",
                    );
                } else {
                    report.lost += count;
                    interval.lost += count;
                }
            }
            "sample" => {
                let (pid, tid) = (n(&event, "pid"), n(&event, "tid"));
                let (Some(pid), Some(tid)) = (pid, tid) else {
                    diag(
                        &mut report,
                        ln,
                        "invalid_sample",
                        "sample requires pid and tid",
                    );
                    continue;
                };
                if threads.get(&tid) != Some(&pid) {
                    diag(
                        &mut report,
                        ln,
                        "thread_mismatch",
                        "sample thread is not mapped to its process",
                    );
                    continue;
                }
                let comm = processes.get(&pid).cloned().unwrap_or_else(|| {
                    diag(
                        &mut report,
                        ln,
                        "missing_process",
                        "process metadata is missing",
                    );
                    format!("pid:{pid}")
                });
                let frames = arr(&event, "frames").unwrap_or(&[]);
                if frames.len() > options.limits.max_frames.min(MAX_FRAMES) {
                    diag(&mut report, ln, "frame_limit", "stack exceeds frame limit");
                    continue;
                }
                let mut stack = Vec::new();
                let mut missing = 0;
                for f in frames {
                    let module = s(f, "module").unwrap_or("?");
                    let addr = n(f, "addr");
                    let name = addr
                        .and_then(|a| symbols.resolve(module, a))
                        .or_else(|| s(f, "name"));
                    if let Some(name) = name {
                        stack.push(name.to_owned());
                    } else {
                        stack.push(format!("{module}+0x{:x}", addr.unwrap_or(0)));
                        missing += 1;
                        report.missing_symbols += 1;
                    }
                }
                stack.reverse();
                stack.push(format!("{comm};tid:{tid}"));
                let folded = stack.join(";");
                *report.folded.entry(folded).or_default() += 1;
                report.samples += 1;
                interval.samples += 1;
                interval.unmapped += missing;
                report.unmapped += missing;
                if let Some(prev) = last_sample {
                    if ts.saturating_sub(prev) > 100_000_000 {
                        finalize(&mut report, &mut interval);
                        interval.start = ts;
                        interval.end = ts;
                        interval.samples = 1;
                        interval.unmapped = missing;
                    }
                }
                last_sample = Some(ts);
            }
            other => diag(
                &mut report,
                ln,
                "unknown_type",
                &format!("unsupported event type: {other}"),
            ),
        }
    }
    finalize(&mut report, &mut interval);
    report
}
fn diag(r: &mut Report, line: usize, code: &str, msg: &str) {
    r.diagnostics.push(Diagnostic {
        line,
        code: code.into(),
        message: msg.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn attribution_conserves_samples_and_resolves_symbols() {
        let data=b"{\"version\":1,\"type\":\"process\",\"ts\":1,\"pid\":4,\"name\":\"worker\"}\n{\"version\":1,\"type\":\"thread\",\"ts\":2,\"pid\":4,\"tid\":9}\n{\"version\":1,\"type\":\"sample\",\"ts\":3,\"pid\":4,\"tid\":9,\"frames\":[{\"module\":\"app\",\"addr\":16}]}\n{\"version\":1,\"type\":\"lost\",\"ts\":4,\"count\":2}\n";
        let mut sm = SymbolMap::new();
        sm.insert("app", 16, "main");
        let r = analyze(Cursor::new(data), &sm, &Options::default());
        assert_eq!(r.samples, 1);
        assert_eq!(r.lost, 2);
        assert!(r.folded_text().contains("main;worker;tid:9 1"));
        assert_eq!(r.samples + r.lost, 3);
    }
    #[test]
    fn recovery_reports_missing_symbols_and_clock_discontinuity() {
        let data=b"{\"version\":1,\"type\":\"process\",\"ts\":9,\"pid\":1,\"name\":\"p\"}\n{\"version\":1,\"type\":\"thread\",\"ts\":10,\"pid\":1,\"tid\":2}\n{\"version\":1,\"type\":\"sample\",\"ts\":11,\"pid\":1,\"tid\":2,\"frames\":[{\"module\":\"unknown\",\"addr\":32}]}\n{bad}\n{\"version\":1,\"type\":\"sample\",\"ts\":5,\"pid\":1,\"tid\":2,\"frames\":[]}\n";
        let r = analyze(
            Cursor::new(data),
            &SymbolMap::new(),
            &Options {
                recover: true,
                ..Options::default()
            },
        );
        assert_eq!(r.samples, 2);
        assert!(r.diagnostics.iter().any(|d| d.code == "malformed_json"));
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "clock_discontinuity"));
        assert_eq!(r.unmapped, 1);
    }
}
