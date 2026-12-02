use std::fmt::Write as _;

const MAX_PATTERN_BYTES: usize = 8_192;
const MAX_NESTING: usize = 64;
const MAX_REPETITION: u32 = 256;
const MAX_NODES: usize = 4_096;
const MAX_ESTIMATED_STATES: u64 = 1_000_000;

#[derive(Clone, Debug)]
struct Node {
    kind: Kind,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
enum Kind {
    Atom(String),
    Group(Box<Node>),
    Sequence(Vec<Node>),
    Alternative(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
    Backreference,
}

#[derive(Clone, Debug)]
struct ParseError {
    message: String,
    offset: usize,
}

#[derive(Clone, Debug)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Finding {
    code: &'static str,
    severity: &'static str,
    message: &'static str,
    span: Span,
    witness: String,
    remediation: &'static str,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pattern: String,
    status: String,
    estimated_states: Option<u64>,
    findings: Vec<Finding>,
    error_offset: Option<usize>,
    error_message: Option<String>,
}

struct Parser<'a> {
    source: &'a str,
    bytes: &'a [u8],
    position: usize,
    depth: usize,
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            position: 0,
            depth: 0,
            nodes: 0,
        }
    }

    fn parse(mut self) -> Result<Node, ParseError> {
        let node = self.expression()?;
        if self.position != self.bytes.len() {
            return Err(self.error("unexpected closing group", self.position));
        }
        Ok(node)
    }

    fn expression(&mut self) -> Result<Node, ParseError> {
        let start = self.position;
        let mut branches = vec![self.sequence()?];
        while self.peek() == Some(b'|') {
            self.position += 1;
            branches.push(self.sequence()?);
        }
        if branches.len() == 1 {
            Ok(branches.remove(0))
        } else {
            self.node(Kind::Alternative(branches), start, self.position)
        }
    }

    fn sequence(&mut self) -> Result<Node, ParseError> {
        let start = self.position;
        let mut items = Vec::new();
        while !matches!(self.peek(), None | Some(b')' | b'|')) {
            items.push(self.piece()?);
        }
        if items.len() == 1 {
            Ok(items.remove(0))
        } else {
            self.node(Kind::Sequence(items), start, self.position)
        }
    }

    fn piece(&mut self) -> Result<Node, ParseError> {
        let mut node = self.atom()?;
        let start = node.start;
        let quantifier = match self.peek() {
            Some(b'*') => {
                self.position += 1;
                Some((0, None))
            }
            Some(b'+') => {
                self.position += 1;
                Some((1, None))
            }
            Some(b'?') => {
                self.position += 1;
                Some((0, Some(1)))
            }
            Some(b'{') => {
                let quantifier_start = self.position;
                self.position += 1;
                let minimum = self.number()?;
                let maximum = if self.peek() == Some(b',') {
                    self.position += 1;
                    if self.peek() == Some(b'}') {
                        None
                    } else {
                        Some(self.number()?)
                    }
                } else {
                    Some(minimum)
                };
                if self.peek() != Some(b'}') {
                    return Err(self.error("unterminated repetition", quantifier_start));
                }
                self.position += 1;
                if minimum > MAX_REPETITION || maximum.is_some_and(|value| value > MAX_REPETITION) {
                    return Err(self.error("repetition bound exceeds 256", quantifier_start));
                }
                if maximum.is_some_and(|value| value < minimum) {
                    return Err(self.error("repetition maximum is below minimum", quantifier_start));
                }
                Some((minimum, maximum))
            }
            _ => None,
        };
        if let Some((minimum, maximum)) = quantifier {
            if matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) {
                return Err(self.error(
                    "multiple quantifiers on one atom are unsupported",
                    self.position,
                ));
            }
            node = self.node(
                Kind::Repeat(Box::new(node), minimum, maximum),
                start,
                self.position,
            )?;
        }
        Ok(node)
    }

    fn atom(&mut self) -> Result<Node, ParseError> {
        let start = self.position;
        let byte = self
            .peek()
            .ok_or_else(|| self.error("expected atom", self.position))?;
        self.position += 1;
        let kind = match byte {
            b'(' => {
                self.depth += 1;
                if self.depth > MAX_NESTING {
                    return Err(self.error("nesting exceeds 64", start));
                }
                let inner = self.expression()?;
                if self.peek() != Some(b')') {
                    return Err(self.error("unclosed group", start));
                }
                self.position += 1;
                self.depth -= 1;
                Kind::Group(Box::new(inner))
            }
            b')' => return Err(self.error("unexpected closing group", start)),
            b'[' => {
                let mut escaped = false;
                let mut closed = false;
                while let Some(current) = self.peek() {
                    self.position += 1;
                    if escaped {
                        escaped = false;
                    } else if current == b'\\' {
                        escaped = true;
                    } else if current == b']' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(self.error("unclosed character class", start));
                }
                let body = &self.source[start + 1..self.position - 1];
                if body.is_empty() {
                    return Err(self.error("empty character class", start));
                }
                Kind::Atom(self.source[start..self.position].to_owned())
            }
            b'\\' => {
                let escaped = self
                    .peek()
                    .ok_or_else(|| self.error("trailing escape", start))?;
                self.position += 1;
                if escaped.is_ascii_digit() {
                    while self.peek().is_some_and(|digit| digit.is_ascii_digit()) {
                        self.position += 1;
                    }
                    Kind::Backreference
                } else if matches!(
                    escaped,
                    b'd' | b'D'
                        | b'w'
                        | b'W'
                        | b's'
                        | b'S'
                        | b't'
                        | b'n'
                        | b'r'
                        | b'f'
                        | b'\\'
                        | b'.'
                        | b'+'
                        | b'*'
                        | b'?'
                        | b'('
                        | b')'
                        | b'['
                        | b']'
                        | b'{'
                        | b'}'
                        | b'|'
                        | b'^'
                        | b'$'
                ) {
                    Kind::Atom(self.source[start..self.position].to_owned())
                } else {
                    return Err(self.error("unsupported escape", start));
                }
            }
            b'.' | b'^' | b'$' => Kind::Atom((byte as char).to_string()),
            b'*' | b'+' | b'?' | b'{' => {
                return Err(self.error("quantifier has no preceding atom", start))
            }
            b'|' => return Err(self.error("unexpected alternation", start)),
            _ if byte.is_ascii() => Kind::Atom((byte as char).to_string()),
            _ => return Err(self.error("non-ASCII literals are unsupported", start)),
        };
        self.node(kind, start, self.position)
    }

    fn number(&mut self) -> Result<u32, ParseError> {
        let start = self.position;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
        if start == self.position {
            return Err(self.error("expected repetition number", start));
        }
        self.source[start..self.position]
            .parse()
            .map_err(|_| self.error("invalid repetition number", start))
    }

    fn node(&mut self, kind: Kind, start: usize, end: usize) -> Result<Node, ParseError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(self.error("syntax tree exceeds 4096 nodes", start));
        }
        Ok(Node { kind, start, end })
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }
    fn error(&self, message: &str, offset: usize) -> ParseError {
        ParseError {
            message: message.to_owned(),
            offset,
        }
    }
}

fn possible_start(node: &Node) -> Option<String> {
    match &node.kind {
        Kind::Atom(text) => Some(token_class(text)),
        Kind::Group(inner) => possible_start(inner),
        Kind::Backreference => None,
        Kind::Alternative(branches) => {
            let starts: Vec<String> = branches.iter().filter_map(possible_start).collect();
            if starts.is_empty() {
                None
            } else {
                Some(starts.join("|"))
            }
        }
        Kind::Sequence(items) => items.first().and_then(possible_start),
        Kind::Repeat(inner, minimum, _) if *minimum > 0 => possible_start(inner),
        Kind::Repeat(_, _, _) => None,
    }
}

fn token_class(token: &str) -> String {
    match token {
        "." => "<any>".to_owned(),
        "\\d" | "\\w" | "\\s" => token.to_owned(),
        value if value.starts_with('[') => value.to_owned(),
        value if value.starts_with('\\') => value[1..].to_owned(),
        value => value.to_owned(),
    }
}

fn overlaps(left: &str, right: &str) -> bool {
    left == right
        || left == "<any>"
        || right == "<any>"
        || left.split('|').any(|a| right.split('|').any(|b| a == b))
}

fn render(node: &Node, pattern: &str) -> String {
    pattern[node.start..node.end].to_owned()
}

fn finding(
    code: &'static str,
    severity: &'static str,
    message: &'static str,
    node: &Node,
    pattern: &str,
    witness: String,
    remediation: &'static str,
) -> Finding {
    Finding {
        code,
        severity,
        message,
        span: Span {
            start: node.start,
            end: node.end,
        },
        witness: if witness.is_empty() {
            render(node, pattern)
        } else {
            witness
        },
        remediation,
    }
}

fn inspect(node: &Node, pattern: &str, findings: &mut Vec<Finding>) {
    match &node.kind {
        Kind::Repeat(inner, _, maximum) => {
            if matches!(unwrapped(inner).kind, Kind::Repeat(..)) {
                findings.push(finding("nested_repetition", "high", "a repeated expression contains another repetition, allowing many backtracking partitions", node, pattern, render(node, pattern), "Collapse the repetitions into one quantifier, such as a+, or use a linear-time matching engine."));
            }
            if maximum.is_none() {
                if let Kind::Alternative(branches) = &unwrapped(inner).kind {
                    let starts: Vec<Option<String>> = branches.iter().map(possible_start).collect();
                    if starts.iter().enumerate().any(|(i, left)| {
                        starts.iter().skip(i + 1).any(|right| {
                            left.as_ref()
                                .zip(right.as_ref())
                                .is_some_and(|(a, b)| overlaps(a, b))
                        })
                    }) {
                        findings.push(finding("ambiguous_repetition", "high", "an unbounded repetition contains alternatives with overlapping prefixes", node, pattern, render(node, pattern), "Make the alternatives disjoint or factor their common prefix before repetition."));
                    }
                }
                if let Kind::Sequence(items) = &unwrapped(inner).kind {
                    let repeated = items
                        .iter()
                        .filter(|item| matches!(item.kind, Kind::Repeat(..)))
                        .count();
                    if repeated > 1 {
                        findings.push(finding("ambiguous_repetition", "high", "multiple repeated components can divide the same input in different ways", node, pattern, render(node, pattern), "Use disjoint delimiters between repeated components or constrain one component."));
                    }
                }
            }
            inspect(inner, pattern, findings);
        }
        Kind::Group(inner) => inspect(inner, pattern, findings),
        Kind::Alternative(branches) => {
            for i in 0..branches.len() {
                for right in branches.iter().skip(i + 1) {
                    if possible_start(&branches[i])
                        .zip(possible_start(right))
                        .is_some_and(|(a, b)| overlaps(&a, &b))
                    {
                        let mut item = finding("overlapping_alternatives", "medium", "alternatives can begin with the same token and may require backtracking", node, pattern, format!("{} | {}", render(&branches[i], pattern), render(right, pattern)), "Give alternatives distinct prefixes or factor their common prefix.");
                        item.span = Span {
                            start: branches[i].start,
                            end: right.end,
                        };
                        findings.push(item);
                        break;
                    }
                }
            }
            for branch in branches {
                inspect(branch, pattern, findings);
            }
        }
        Kind::Sequence(items) => {
            for item in items {
                inspect(item, pattern, findings);
            }
        }
        Kind::Backreference => findings.push(finding(
            "backreference",
            "high",
            "backreferences require non-regular matching and may cause extensive search",
            node,
            pattern,
            render(node, pattern),
            "Avoid backreferences, or bound both captured text and input length.",
        )),
        Kind::Atom(_) => {}
    }
}

fn state_cost(node: &Node) -> Result<Option<u64>, ()> {
    match &node.kind {
        Kind::Atom(_) => Ok(Some(1)),
        Kind::Group(inner) => state_cost(inner),
        Kind::Backreference => Ok(None),
        Kind::Sequence(items) => {
            let mut total = 0_u64;
            for item in items {
                let Some(cost) = state_cost(item)? else {
                    return Ok(None);
                };
                total = total.checked_add(cost).ok_or(())?;
            }
            Ok(Some(total))
        }
        Kind::Alternative(branches) => {
            let mut total = 1_u64;
            for branch in branches {
                let Some(cost) = state_cost(branch)? else {
                    return Ok(None);
                };
                total = total.checked_add(cost).ok_or(())?;
            }
            Ok(Some(total))
        }
        Kind::Repeat(inner, minimum, maximum) => {
            let Some(body) = state_cost(inner)? else {
                return Ok(None);
            };
            let copies = maximum.unwrap_or(*minimum);
            let states = body
                .checked_mul(u64::from(copies))
                .and_then(|value| value.checked_add(1))
                .ok_or(())?;
            Ok(Some(states))
        }
    }
}

fn unwrapped(mut node: &Node) -> &Node {
    while let Kind::Group(inner) = &node.kind {
        node = inner;
    }
    node
}

pub fn analyze(pattern: &str) -> Analysis {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Analysis {
            pattern: pattern.to_owned(),
            status: "resource_limit".to_owned(),
            estimated_states: None,
            findings: Vec::new(),
            error_offset: Some(MAX_PATTERN_BYTES),
            error_message: Some("pattern exceeds 8192 bytes".to_owned()),
        };
    }
    match Parser::new(pattern).parse() {
        Err(error) => Analysis {
            pattern: pattern.to_owned(),
            status: "invalid".to_owned(),
            estimated_states: None,
            findings: Vec::new(),
            error_offset: Some(error.offset),
            error_message: Some(error.message),
        },
        Ok(ast) => {
            let mut findings = Vec::new();
            inspect(&ast, pattern, &mut findings);
            let cost = state_cost(&ast);
            let (status, estimated_states) = match cost {
                Err(()) => ("resource_limit".to_owned(), None),
                Ok(None) => ("unknown".to_owned(), None),
                Ok(Some(value)) if value > MAX_ESTIMATED_STATES => {
                    ("resource_limit".to_owned(), None)
                }
                Ok(Some(value)) => ("estimated".to_owned(), Some(value)),
            };
            Analysis {
                pattern: pattern.to_owned(),
                status,
                estimated_states,
                findings,
                error_offset: None,
                error_message: None,
            }
        }
    }
}

impl Analysis {
    pub fn to_json(&self) -> String {
        let states = self
            .estimated_states
            .map_or("null".to_owned(), |value| value.to_string());
        let mut output = format!(
            "{{\"pattern\":{},\"status\":{},\"estimated_states\":{},\"findings\":[",
            json_string(&self.pattern),
            json_string(&self.status),
            states
        );
        for (index, item) in self.findings.iter().enumerate() {
            if index > 0 {
                output.push(',');
            }
            let _ = write!(output, "{{\"code\":{},\"severity\":{},\"message\":{},\"span\":{{\"start\":{},\"end\":{}}},\"witness\":{},\"remediation\":{}}}", json_string(item.code), json_string(item.severity), json_string(item.message), item.span.start, item.span.end, json_string(&item.witness), json_string(item.remediation));
        }
        output.push(']');
        if let Some(offset) = self.error_offset {
            let _ = write!(output, ",\"error_offset\":{offset}");
            if let Some(message) = self.error_message.as_deref() {
                let _ = write!(output, ",\"error\":{}", json_string(message));
            }
        }
        output.push('}');
        output
    }
}

fn json_string(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            value if value.is_control() => {
                let _ = write!(output, "\\u{:04x}", value as u32);
            }
            value => output.push(value),
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use super::analyze;

    #[test]
    fn safe_and_risky_patterns_have_stable_spans() {
        assert!(analyze("[a-z]+\\d?").findings.is_empty());
        let nested = analyze("(a+)+");
        assert_eq!(nested.findings[0].code, "nested_repetition");
        assert_eq!(
            (nested.findings[0].span.start, nested.findings[0].span.end),
            (0, 5)
        );
        assert_eq!(analyze("(a|aa)+").findings[0].code, "ambiguous_repetition");
    }

    #[test]
    fn malformed_and_nonregular_patterns_have_explicit_outcomes() {
        let malformed = analyze("(abc");
        assert_eq!(malformed.status, "invalid");
        assert_eq!(malformed.error_offset, Some(0));
        assert_eq!(analyze("(a)\\1").status, "unknown");
    }

    #[test]
    fn bounds_and_json_output_are_deterministic() {
        let growth = analyze("((a{256}){256}){256}");
        assert_eq!(growth.status, "resource_limit");
        assert_eq!(growth.estimated_states, None);
        let document = analyze("a+").to_json();
        assert_eq!(
            document,
            r#"{"pattern":"a+","status":"estimated","estimated_states":2,"findings":[]}"#
        );
        assert!(analyze("(a|b)").to_json().contains("\"findings\":[]"));
    }
}
