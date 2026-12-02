use std::{
    env, fs,
    io::{self, Read},
    process,
};

#[derive(Clone, Debug)]
struct Node {
    kind: Kind,
    start: usize,
    end: usize,
}
#[derive(Clone, Debug)]
enum Kind {
    Atom(String),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, Option<u32>),
    Backref,
}
struct Span {
    start: usize,
    end: usize,
}
struct Finding {
    code: String,
    severity: String,
    message: String,
    span: Span,
    witness: String,
    remediation: String,
}
struct ResultDoc {
    pattern: String,
    status: String,
    estimated_states: Option<u64>,
    findings: Vec<Finding>,
}
fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('\"');
    o
}
impl ResultDoc {
    fn json(&self) -> String {
        let states = self
            .estimated_states
            .map_or("null".into(), |n| n.to_string());
        let findings=self.findings.iter().map(|f|format!("{{\"code\":{},\"severity\":{},\"message\":{},\"span\":{{\"start\":{},\"end\":{}}},\"witness\":{},\"remediation\":{}}}",quote(&f.code),quote(&f.severity),quote(&f.message),f.span.start,f.span.end,quote(&f.witness),quote(&f.remediation))).collect::<Vec<_>>().join(",");
        format!(
            "{{\"pattern\":{},\"status\":{},\"estimated_states\":{},\"findings\":[{}]}}",
            quote(&self.pattern),
            quote(&self.status),
            states,
            findings
        )
    }
}
struct Parser<'a> {
    s: &'a str,
    bytes: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            s,
            bytes: s.as_bytes(),
            i: 0,
            depth: 0,
        }
    }
    fn expression(&mut self) -> Result<Node, String> {
        let start = self.i;
        let mut arms = vec![self.sequence()?];
        while self.peek() == Some(b'|') {
            self.i += 1;
            arms.push(self.sequence()?);
        }
        let end = self.i;
        Ok(if arms.len() == 1 {
            arms.remove(0)
        } else {
            Node {
                kind: Kind::Alt(arms),
                start,
                end,
            }
        })
    }
    fn sequence(&mut self) -> Result<Node, String> {
        let start = self.i;
        let mut xs = Vec::new();
        while !matches!(self.peek(), None | Some(b')' | b'|')) {
            xs.push(self.piece()?);
        }
        let end = self.i;
        Ok(if xs.len() == 1 {
            xs.remove(0)
        } else {
            Node {
                kind: Kind::Seq(xs),
                start,
                end,
            }
        })
    }
    fn piece(&mut self) -> Result<Node, String> {
        let mut n = self.atom()?;
        if let Some(q) = self.peek() {
            let (_min, max) = match q {
                b'*' => (0, None),
                b'+' => (1, None),
                b'?' => (0, Some(1)),
                b'{' => {
                    self.i += 1;
                    let a = self.number()?;
                    let b = if self.peek() == Some(b',') {
                        self.i += 1;
                        if self.peek() == Some(b'}') {
                            None
                        } else {
                            Some(self.number()?)
                        }
                    } else {
                        Some(a)
                    };
                    if self.peek() != Some(b'}') {
                        return Err("unterminated repetition".into());
                    }
                    self.i += 1;
                    if a > 256 || b.is_some_and(|v| v > 256) || b.is_some_and(|v| v < a) {
                        return Err("repetition bound invalid or above 256".into());
                    }
                    (a, b)
                }
                _ => return Ok(n),
            };
            if q != b'{' {
                self.i += 1;
            }
            let end = self.i;
            let start = n.start;
            n = Node {
                kind: Kind::Repeat(Box::new(n), max),
                start,
                end,
            };
        }
        Ok(n)
    }
    fn number(&mut self) -> Result<u32, String> {
        let st = self.i;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
        }
        if st == self.i {
            return Err("expected repetition number".into());
        }
        self.s[st..self.i]
            .parse()
            .map_err(|_| "invalid repetition number".into())
    }
    fn atom(&mut self) -> Result<Node, String> {
        let st = self.i;
        let b = self.peek().ok_or("expected atom")?;
        self.i += 1;
        let kind = match b {
            b'(' => {
                self.depth += 1;
                if self.depth > 64 {
                    return Err("nesting exceeds 64".into());
                }
                let n = self.expression()?;
                if self.peek() != Some(b')') {
                    return Err("unclosed group".into());
                }
                self.i += 1;
                self.depth -= 1;
                n.kind
            }
            b')' => return Err("unexpected closing group".into()),
            b'[' => {
                while let Some(c) = self.peek() {
                    self.i += 1;
                    if c == b']' {
                        break;
                    }
                }
                if self.bytes.get(self.i - 1) != Some(&b']') {
                    return Err("unclosed character class".into());
                }
                Kind::Atom(self.s[st..self.i].into())
            }
            b'\\' => {
                let c = self.peek().ok_or("trailing escape")?;
                self.i += 1;
                if c.is_ascii_digit() {
                    while self.peek().is_some_and(|d| d.is_ascii_digit()) {
                        self.i += 1;
                    }
                    Kind::Backref
                } else {
                    Kind::Atom(self.s[st..self.i].into())
                }
            }
            b'.' | b'^' | b'$' => Kind::Atom((b as char).to_string()),
            _ => {
                if !b.is_ascii() {
                    return Err("non-ASCII literals must be escaped in this subset".into());
                }
                Kind::Atom((b as char).to_string())
            }
        };
        Ok(Node {
            kind,
            start: st,
            end: self.i,
        })
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.i).copied()
    }
}
fn first(n: &Node) -> String {
    match &n.kind {
        Kind::Atom(s) => s.chars().next().unwrap_or('?').to_string(),
        Kind::Seq(xs) => xs.first().map(first).unwrap_or_default(),
        Kind::Repeat(x, ..) => first(x),
        _ => String::new(),
    }
}
fn walk(n: &Node, fs: &mut Vec<Finding>, factor: &mut u64) {
    match &n.kind {
        Kind::Repeat(x, max) => {
            if matches!(x.kind, Kind::Repeat(..)) {
                fs.push(finding("nested_repetition","high",n,"nested repetition can multiply backtracking paths","(a+)+","Rewrite as a single repetition, such as a+, or use an engine with guaranteed linear-time matching."));
            }
            if max.is_none() && matches!(x.kind, Kind::Alt(_) | Kind::Seq(_)) {
                fs.push(finding("ambiguous_repetition","high",n,"repeated group can repartition the same input in multiple ways","(a|aa)+","Make alternatives disjoint or replace the repeated group with a deterministic character class."));
            }
            *factor = factor.saturating_mul(max.unwrap_or(2).saturating_add(1) as u64);
            walk(x, fs, factor)
        }
        Kind::Alt(xs) => {
            *factor = factor.saturating_mul(xs.len().max(1) as u64);
            for i in 0..xs.len() {
                for y in xs.iter().skip(i + 1) {
                    let a = first(&xs[i]);
                    let b = first(y);
                    if !a.is_empty() && a == b {
                        let mut f=finding("overlapping_alternatives","medium",n,"alternatives share a leading token and may require backtracking","","Make alternatives begin with distinct tokens or factor their common prefix.");
                        f.span = Span {
                            start: xs[i].start.min(y.start),
                            end: xs[i].end.max(y.end),
                        };
                        f.witness = String::new();
                        fs.push(f);
                        break;
                    }
                }
            }
            for x in xs {
                walk(x, fs, factor)
            }
        }
        Kind::Seq(xs) => {
            for x in xs {
                walk(x, fs, factor)
            }
        }
        Kind::Backref => fs.push(finding(
            "backreference",
            "high",
            n,
            "backreferences require non-regular matching and can cause excessive search",
            "(a+)\\1",
            "Avoid backreferences or bound the captured text and input length.",
        )),
        _ => {}
    }
}
fn finding(
    code: &str,
    severity: &str,
    n: &Node,
    message: &str,
    witness: &str,
    remediation: &str,
) -> Finding {
    Finding {
        code: code.into(),
        severity: severity.into(),
        message: message.into(),
        span: Span {
            start: n.start,
            end: n.end,
        },
        witness: witness.into(),
        remediation: remediation.into(),
    }
}
fn analyze(pattern: &str) -> ResultDoc {
    let mut p = Parser::new(pattern);
    match p.expression() {
        Ok(ast) if p.i == p.bytes.len() => {
            let mut findings = Vec::new();
            let mut factor = 1u64;
            walk(&ast, &mut findings, &mut factor);
            let mut status = "estimated";
            let mut states = Some(factor.saturating_mul(pattern.len() as u64 + 1));
            if *states.as_ref().unwrap() > 1_000_000 {
                status = "resource_limit";
                states = None;
            }
            ResultDoc {
                pattern: pattern.into(),
                status: status.into(),
                estimated_states: states,
                findings,
            }
        }
        Ok(_) => ResultDoc {
            pattern: pattern.into(),
            status: "invalid".into(),
            estimated_states: None,
            findings: vec![],
        },
        Err(e) => ResultDoc {
            pattern: pattern.into(),
            status: format!("invalid: {e}"),
            estimated_states: None,
            findings: vec![],
        },
    }
}
fn main() {
    let args: Vec<String> = env::args().collect();
    let input = if let Some(path) = args.get(1) {
        fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("{e}");
            process::exit(2)
        })
    } else {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s).unwrap();
        s
    };
    for line in input.lines() {
        let out = analyze(line);
        println!("{}", out.json());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flags_and_spans() {
        let r = analyze("(a+)+");
        assert_eq!(r.findings[0].code, "nested_repetition");
        assert_eq!((r.findings[0].span.start, r.findings[0].span.end), (0, 5));
    }
    #[test]
    fn accepts_safe_and_rejects_malformed() {
        assert!(analyze("[a-z]+\\d?").findings.is_empty());
        assert_eq!(analyze("(abc").status, "invalid: unclosed group");
    }
}
