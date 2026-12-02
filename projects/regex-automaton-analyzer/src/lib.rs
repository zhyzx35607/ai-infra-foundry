use std::collections::{BTreeSet, VecDeque};

const MAX_PATTERN_BYTES: usize = 16_384;
const MAX_REPEAT: usize = 1_000;

#[derive(Clone, Debug, PartialEq)]
enum Expr {
    Empty,
    Atom(String),
    Concat(Vec<Expr>),
    Alt(Vec<Expr>),
    Repeat(Box<Expr>, usize, Option<usize>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedSyntax {
    pub offset: usize,
    pub construct: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Risk {
    pub code: String,
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub pattern: String,
    pub supported: bool,
    pub nfa_states: Option<usize>,
    pub nfa_transitions: Option<usize>,
    pub dfa_states: usize,
    pub state_cap: usize,
    pub cap_reached: bool,
    pub unsupported: Vec<UnsupportedSyntax>,
    pub risks: Vec<Risk>,
}

fn json_string(value: &str) -> String {
    let mut result = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c.is_control() => result.push_str(&format!("\\u{:04x}", c as u32)),
            c => result.push(c),
        }
    }
    result.push('"');
    result
}

impl Report {
    pub fn to_json(&self) -> String {
        let unsupported = self.unsupported.iter().map(|item| format!(
            "{{\"offset\":{},\"construct\":{},\"reason\":{}}}", item.offset, json_string(&item.construct), json_string(&item.reason)
        )).collect::<Vec<_>>().join(",");
        let risks = self.risks.iter().map(|risk| format!(
            "{{\"code\":{},\"explanation\":{}}}", json_string(&risk.code), json_string(&risk.explanation)
        )).collect::<Vec<_>>().join(",");
        let optional = |value: Option<usize>| value.map_or_else(|| "null".into(), |n| n.to_string());
        format!("{{\"pattern\":{},\"supported\":{},\"nfa_states\":{},\"nfa_transitions\":{},\"dfa_states\":{},\"state_cap\":{},\"cap_reached\":{},\"unsupported\":[{}],\"risks\":[{}]}}",
            json_string(&self.pattern), self.supported, optional(self.nfa_states), optional(self.nfa_transitions), self.dfa_states, self.state_cap, self.cap_reached, unsupported, risks)
    }
}

struct Parser<'a> {
    chars: Vec<(usize, char)>,
    index: usize,
    source_len: usize,
    _source: &'a str,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self { chars: source.char_indices().collect(), index: 0, source_len: source.len(), _source: source }
    }
    fn peek(&self) -> Option<char> { self.chars.get(self.index).map(|item| item.1) }
    fn offset(&self) -> usize { self.chars.get(self.index).map_or(self.source_len, |item| item.0) }
    fn take(&mut self) -> Option<char> { let c = self.peek()?; self.index += 1; Some(c) }
    fn unsupported(&self, c: char, reason: &str, out: &mut Vec<UnsupportedSyntax>) {
        out.push(UnsupportedSyntax { offset: self.offset(), construct: c.to_string(), reason: reason.to_owned() });
    }
    fn parse(mut self, unsupported: &mut Vec<UnsupportedSyntax>) -> Option<Expr> {
        let expr = self.alternation(unsupported)?;
        while let Some(c) = self.peek() {
            self.unsupported(c, "unexpected trailing syntax", unsupported);
            self.take();
        }
        if unsupported.is_empty() { Some(expr) } else { None }
    }
    fn alternation(&mut self, out: &mut Vec<UnsupportedSyntax>) -> Option<Expr> {
        let mut alternatives = vec![self.concatenation(out)?];
        while self.peek() == Some('|') { self.take(); alternatives.push(self.concatenation(out)?); }
        Some(if alternatives.len() == 1 { alternatives.remove(0) } else { Expr::Alt(alternatives) })
    }
    fn concatenation(&mut self, out: &mut Vec<UnsupportedSyntax>) -> Option<Expr> {
        let mut parts = Vec::new();
        while !matches!(self.peek(), None | Some(')') | Some('|')) { parts.push(self.quantified(out)?); }
        Some(match parts.len() { 0 => Expr::Empty, 1 => parts.remove(0), _ => Expr::Concat(parts) })
    }
    fn quantified(&mut self, out: &mut Vec<UnsupportedSyntax>) -> Option<Expr> {
        let mut atom = self.atom(out)?;
        match self.peek() {
            Some('*') => { self.take(); atom = Expr::Repeat(Box::new(atom), 0, None); }
            Some('+') => { self.take(); atom = Expr::Repeat(Box::new(atom), 1, None); }
            Some('?') => { self.take(); atom = Expr::Repeat(Box::new(atom), 0, Some(1)); }
            Some('{') => {
                let at = self.offset(); self.take();
                let min = self.number();
                let max = if self.peek() == Some(',') { self.take(); self.number() } else { min };
                if let Some(lo) = min.filter(|_| self.peek() == Some('}')) {
                    self.take();
                    if lo > MAX_REPEAT || max.is_some_and(|n| n > MAX_REPEAT) || max.is_some_and(|n| n < lo) {
                        out.push(UnsupportedSyntax { offset: at, construct: "{...}".into(), reason: format!("repeat bounds must be ordered and at most {MAX_REPEAT}") });
                    } else { atom = Expr::Repeat(Box::new(atom), lo, max); }
                } else {
                    out.push(UnsupportedSyntax { offset: at, construct: "{".into(), reason: "malformed bounded quantifier".into() });
                    while !matches!(self.peek(), None | Some('}')) { self.take(); }
                    if self.peek() == Some('}') { self.take(); }
                }
            }
            _ => {}
        }
        if matches!(self.peek(), Some('*' | '+' | '?' | '{')) {
            let c = self.peek().unwrap(); self.unsupported(c, "stacked quantifiers are unsupported", out); self.take();
        }
        Some(atom)
    }
    fn number(&mut self) -> Option<usize> {
        let start = self.index; let mut value = 0usize;
        while let Some(c) = self.peek().filter(char::is_ascii_digit) {
            self.take(); value = value.saturating_mul(10).saturating_add(c.to_digit(10)? as usize);
        }
        (self.index > start).then_some(value)
    }
    fn atom(&mut self, out: &mut Vec<UnsupportedSyntax>) -> Option<Expr> {
        let at = self.offset(); let c = self.take()?;
        match c {
            '(' => {
                if self.peek() == Some('?') { out.push(UnsupportedSyntax { offset: at, construct: "(?".into(), reason: "lookaround and special groups are unsupported".into() }); }
                let expr = self.alternation(out)?;
                if self.peek() == Some(')') { self.take(); } else { out.push(UnsupportedSyntax { offset: at, construct: "(".into(), reason: "unclosed group".into() }); }
                Some(expr)
            }
            ')' => { out.push(UnsupportedSyntax { offset: at, construct: ")".into(), reason: "unmatched closing parenthesis".into() }); None }
            '[' => {
                let mut first = true;
                while let Some(ch) = self.take() {
                    if ch == ']' && !first { return Some(Expr::Atom("class".into())); }
                    first = false;
                    if ch == '\\' && self.peek().is_some() { self.take(); }
                }
                out.push(UnsupportedSyntax { offset: at, construct: "[".into(), reason: "unclosed character class".into() }); Some(Expr::Atom("class".into()))
            }
            '\\' => match self.take() {
                Some(ch @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => Some(Expr::Atom(format!("\\{ch}"))),
                Some(ch @ ('n' | 'r' | 't')) => Some(Expr::Atom(format!("\\{ch}"))),
                Some(ch) if r"\.^$|?*+()[]{}-".contains(ch) => Some(Expr::Atom(ch.to_string())),
                Some(ch) => { out.push(UnsupportedSyntax { offset: at, construct: format!("\\{ch}"), reason: "unsupported escape".into() }); Some(Expr::Atom("invalid".into())) }
                None => { out.push(UnsupportedSyntax { offset: at, construct: "\\".into(), reason: "trailing escape".into() }); Some(Expr::Atom("invalid".into())) }
            },
            '.' | '^' | '$' => { out.push(UnsupportedSyntax { offset: at, construct: c.to_string(), reason: "wildcards and anchors are outside the documented subset".into() }); Some(Expr::Atom("invalid".into())) }
            '*' | '+' | '?' | '{' => { out.push(UnsupportedSyntax { offset: at, construct: c.to_string(), reason: "quantifier has no preceding atom".into() }); Some(Expr::Atom("invalid".into())) }
            _ => Some(Expr::Atom(c.to_string())),
        }
    }
}

#[derive(Clone, Copy)]
struct Fragment { start: usize, end: usize }
struct Nfa { epsilon: Vec<Vec<usize>>, edges: Vec<(usize, usize, String)> }
impl Nfa {
    fn state(&mut self) -> usize { self.epsilon.push(Vec::new()); self.epsilon.len() - 1 }
    fn edge(&mut self, from: usize, to: usize, label: String) { self.edges.push((from, to, label)); }
    fn compile(&mut self, expr: &Expr) -> Fragment {
        match expr {
            Expr::Empty => { let s = self.state(); let e = self.state(); self.epsilon[s].push(e); Fragment { start: s, end: e } }
            Expr::Atom(label) => { let s = self.state(); let e = self.state(); self.edge(s, e, label.clone()); Fragment { start: s, end: e } }
            Expr::Concat(parts) => {
                let first = self.compile(&parts[0]); let mut end = first.end;
                for part in &parts[1..] { let next = self.compile(part); self.epsilon[end].push(next.start); end = next.end; }
                Fragment { start: first.start, end }
            }
            Expr::Alt(parts) => {
                let s = self.state(); let e = self.state();
                for part in parts { let f = self.compile(part); self.epsilon[s].push(f.start); self.epsilon[f.end].push(e); }
                Fragment { start: s, end: e }
            }
            Expr::Repeat(inner, min, max) => {
                let s = self.state(); let mut cursor = s;
                for _ in 0..*min { let f = self.compile(inner); self.epsilon[cursor].push(f.start); cursor = f.end; }
                match max {
                    Some(hi) => { for _ in *min..*hi { let f = self.compile(inner); let join = self.state(); self.epsilon[cursor].push(join); self.epsilon[cursor].push(f.start); self.epsilon[f.end].push(join); cursor = join; } }
                    None => { let f = self.compile(inner); let end = self.state(); self.epsilon[cursor].push(end); self.epsilon[cursor].push(f.start); self.epsilon[f.end].push(cursor); cursor = end; }
                }
                Fragment { start: s, end: cursor }
            }
        }
    }
    fn closure(&self, seeds: impl Iterator<Item = usize>) -> Vec<usize> {
        let mut seen = BTreeSet::new(); let mut stack: Vec<_> = seeds.collect();
        while let Some(state) = stack.pop() { if seen.insert(state) { stack.extend(self.epsilon[state].iter().copied()); } }
        seen.into_iter().collect()
    }
}

fn estimate_dfa(nfa: &Nfa, start: usize, end: usize, cap: usize) -> (usize, bool) {
    let initial = nfa.closure([start].into_iter()); let mut seen = BTreeSet::new(); seen.insert(initial.clone());
    let mut queue = VecDeque::from([initial]);
    while let Some(subset) = queue.pop_front() {
        let mut labels = BTreeSet::new();
        for state in &subset { for (from, _, label) in &nfa.edges { if from == state { labels.insert(label.clone()); } } }
        for label in labels {
            let mut destinations = BTreeSet::new();
            for state in &subset { for (from, to, edge_label) in &nfa.edges { if from == state && edge_label == &label { destinations.insert(*to); } } }
            let next = nfa.closure(destinations.into_iter());
            if seen.insert(next.clone()) {
                if seen.len() > cap { return (cap, true); }
                queue.push_back(next);
            }
        }
    }
    let _ = end;
    (seen.len(), false)
}

pub fn analyze(pattern: &str, state_cap: usize) -> Report {
    let cap = state_cap.clamp(1, 1_000_000);
    let mut unsupported = Vec::new();
    let expr = if pattern.len() > MAX_PATTERN_BYTES {
        unsupported.push(UnsupportedSyntax { offset: MAX_PATTERN_BYTES, construct: "pattern".into(), reason: format!("pattern exceeds {MAX_PATTERN_BYTES} bytes") }); None
    } else { Parser::new(pattern).parse(&mut unsupported) };
    let mut risks = Vec::new();
    if let Some(expr) = expr {
        let mut nfa = Nfa { epsilon: Vec::new(), edges: Vec::new() };
        let fragment = nfa.compile(&expr);
        let (dfa_states, cap_reached) = estimate_dfa(&nfa, fragment.start, fragment.end, cap);
        if cap_reached { risks.push(Risk { code: "dfa_state_cap_reached".into(), explanation: format!("subset expansion reached the configured cap of {cap} states and stopped") }); }
        if dfa_states > nfa.epsilon.len().saturating_mul(2) { risks.push(Risk { code: "subset_growth".into(), explanation: format!("the subset construction produced {dfa_states} states from {} NFA states", nfa.epsilon.len()) }); }
        Report { pattern: pattern.into(), supported: true, nfa_states: Some(nfa.epsilon.len()), nfa_transitions: Some(nfa.edges.len() + nfa.epsilon.iter().map(Vec::len).sum::<usize>()), dfa_states, state_cap: cap, cap_reached, unsupported, risks }
    } else {
        risks.push(Risk { code: "unsupported_syntax".into(), explanation: "automaton estimates require every construct to be in the documented subset".into() });
        Report { pattern: pattern.into(), supported: false, nfa_states: None, nfa_transitions: None, dfa_states: 0, state_cap: cap, cap_reached: false, unsupported, risks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifies_exponential_family_and_honors_cap() {
        let linear = analyze("a+b+c+d+", 10_000);
        let exponential = analyze("(a|b)*a(a|b){8}", 10_000);
        let capped = analyze("(a|b)*a(a|b){12}", 16);
        assert!(linear.dfa_states < exponential.dfa_states);
        assert!(capped.cap_reached);
        assert!(capped.dfa_states <= 16);
    }
    #[test]
    fn reports_unsupported_with_byte_offset() {
        let report = analyze("ab(?=c)", 100);
        assert!(!report.supported);
        assert!(report.unsupported.iter().any(|issue| issue.offset == 2));
    }
}
