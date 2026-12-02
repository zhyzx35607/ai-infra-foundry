use std::{collections::HashMap, fmt};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
#[derive(Debug, Clone)]
pub struct Rule {
    pub source: String,
    pub line: usize,
    pub pattern: String,
    pub negated: bool,
    pub directory_only: bool,
    pub anchored: bool,
    pub base: String,
    tokens: Vec<Token>,
    has_slash: bool,
}
#[derive(Debug, Clone)]
enum Token {
    Literal(char),
    Any,
    Star,
    GlobStar,
    Class(Vec<char>, bool),
}
#[derive(Debug, Clone)]
pub struct MatchResult {
    pub path: String,
    pub is_dir: bool,
    pub ignored: bool,
    pub last_match: Option<RuleMatch>,
    pub matching_rules: Vec<RuleMatch>,
}
#[derive(Debug, Clone)]
pub struct RuleMatch {
    pub source: String,
    pub line: usize,
    pub pattern: String,
    pub action: String,
}
impl Rule {
    pub fn parse(
        source: impl Into<String>,
        line: usize,
        base: impl Into<String>,
        raw: &str,
    ) -> Result<Option<Self>, Diagnostic> {
        let source = source.into();
        let base = base.into().trim_matches('/').to_string();
        let mut s = raw.trim_end_matches('\r').to_string();
        if s.trim().is_empty() || s.starts_with('#') {
            return Ok(None);
        }
        let literal_prefix = s.starts_with("\\#") || s.starts_with("\\!");
        if literal_prefix {
            s.remove(0);
        }
        let mut negated = false;
        if !literal_prefix && s.starts_with('!') {
            negated = true;
            s.remove(0);
        }
        if s.is_empty() {
            return Err(diag(line, "empty negation pattern"));
        }
        let mut directory_only = false;
        if s.ends_with('/') && !s.ends_with("\\/") {
            directory_only = true;
            s.pop();
        }
        let anchored = s.starts_with('/');
        if anchored {
            s.remove(0);
        }
        if s.is_empty() {
            return Err(diag(line, "pattern has no path component"));
        }
        let has_slash = unescaped_contains(&s, '/');
        let tokens = parse_tokens(&s, line)?;
        Ok(Some(Self {
            source,
            line,
            pattern: s,
            negated,
            directory_only,
            anchored,
            base,
            tokens,
            has_slash,
        }))
    }
    fn applies(&self, path: &str, is_dir: bool) -> bool {
        let rel = if self.base.is_empty() {
            path
        } else if let Some(r) = path
            .strip_prefix(&self.base)
            .and_then(|x| x.strip_prefix('/'))
        {
            r
        } else {
            return false;
        };
        if rel.is_empty() {
            return false;
        }
        let comps: Vec<&str> = rel.split('/').collect();
        if self.directory_only {
            (0..comps.len()).any(|i| {
                (i + 1 < comps.len() || is_dir) && self.match_candidate(&comps[..=i].join("/"))
            })
        } else if self.anchored || self.has_slash {
            self.match_candidate(rel)
        } else {
            comps.iter().any(|c| self.match_candidate(c))
        }
    }
    fn match_candidate(&self, s: &str) -> bool {
        glob_match(&self.tokens, s)
    }
}
#[derive(Default)]
pub struct RuleStack {
    rules: Vec<Rule>,
}
impl RuleStack {
    pub fn add_file(
        &mut self,
        source: impl Into<String>,
        base: impl Into<String>,
        text: &str,
    ) -> Vec<Diagnostic> {
        let (source, base) = (source.into(), base.into());
        let mut ds = Vec::new();
        for (i, l) in text.lines().enumerate() {
            match Rule::parse(source.clone(), i + 1, base.clone(), l) {
                Ok(Some(r)) => self.rules.push(r),
                Ok(None) => {}
                Err(e) => ds.push(e),
            }
        }
        ds
    }
    pub fn evaluate(&self, path: &str, is_dir: bool) -> MatchResult {
        let path = path.trim_start_matches("./").trim_matches('/').to_string();
        let (mut ignored, mut matching) = (false, Vec::new());
        for r in &self.rules {
            if r.applies(&path, is_dir) {
                ignored = !r.negated;
                matching.push(RuleMatch {
                    source: r.source.clone(),
                    line: r.line,
                    pattern: r.pattern.clone(),
                    action: if r.negated { "re-include" } else { "ignore" }.into(),
                })
            }
        }
        let last_match = matching.last().cloned();
        MatchResult {
            path,
            is_dir,
            ignored,
            last_match,
            matching_rules: matching,
        }
    }
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
}
fn diag(line: usize, message: &str) -> Diagnostic {
    Diagnostic {
        line,
        message: message.into(),
    }
}
fn unescaped_contains(s: &str, c: char) -> bool {
    let (mut esc, mut yes) = (false, false);
    for x in s.chars() {
        if esc {
            esc = false
        } else if x == '\\' {
            esc = true
        } else if x == c {
            yes = true
        }
    }
    yes
}
fn parse_tokens(s: &str, line: usize) -> Result<Vec<Token>, Diagnostic> {
    let (mut out, mut it) = (Vec::new(), s.chars().peekable());
    while let Some(c) = it.next() {
        match c {
            '\\' => out.push(Token::Literal(
                it.next().ok_or_else(|| diag(line, "trailing escape"))?,
            )),
            '*' => {
                if it.peek() == Some(&'*') {
                    it.next();
                    if it.peek() == Some(&'*') {
                        return Err(diag(line, "runs of three or more '*' are unsupported"));
                    }
                    out.push(Token::GlobStar)
                } else {
                    out.push(Token::Star)
                }
            }
            '?' => out.push(Token::Any),
            '[' => {
                let mut neg = false;
                if matches!(it.peek(), Some('!') | Some('^')) {
                    neg = true;
                    it.next();
                }
                let mut chars = Vec::new();
                let mut closed = false;
                for n in it.by_ref() {
                    if n == ']' {
                        closed = true;
                        break;
                    }
                    chars.push(n)
                }
                if !closed {
                    return Err(diag(line, "unclosed character class"));
                }
                if chars.is_empty() {
                    return Err(diag(line, "empty character class"));
                }
                out.push(Token::Class(chars, neg))
            }
            _ => out.push(Token::Literal(c)),
        }
    }
    Ok(out)
}
fn glob_match(t: &[Token], s: &str) -> bool {
    fn go(
        t: &[Token],
        c: &[char],
        i: usize,
        j: usize,
        m: &mut HashMap<(usize, usize), bool>,
    ) -> bool {
        if let Some(v) = m.get(&(i, j)) {
            return *v;
        }
        let v = if i == t.len() {
            j == c.len()
        } else {
            match &t[i] {
                Token::Literal(x) => j < c.len() && *x == c[j] && go(t, c, i + 1, j + 1, m),
                Token::Any => j < c.len() && c[j] != '/' && go(t, c, i + 1, j + 1, m),
                Token::Class(xs, n) => {
                    j < c.len()
                        && c[j] != '/'
                        && (xs.contains(&c[j]) != *n)
                        && go(t, c, i + 1, j + 1, m)
                }
                Token::Star => {
                    go(t, c, i + 1, j, m) || (j < c.len() && c[j] != '/' && go(t, c, i, j + 1, m))
                }
                Token::GlobStar => go(t, c, i + 1, j, m) || (j < c.len() && go(t, c, i, j + 1, m)),
            }
        };
        m.insert((i, j), v);
        v
    }
    go(t, &s.chars().collect::<Vec<_>>(), 0, 0, &mut HashMap::new())
}
pub fn json_escape(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c < ' ' => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
pub fn result_json(r: &MatchResult) -> String {
    let matches = r
        .matching_rules
        .iter()
        .map(|m| {
            format!(
                "{{\"source\":{},\"line\":{},\"pattern\":{},\"action\":{}}}",
                json_escape(&m.source),
                m.line,
                json_escape(&m.pattern),
                json_escape(&m.action)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let last = r
        .last_match
        .as_ref()
        .map(|m| {
            format!(
                "{{\"source\":{},\"line\":{},\"pattern\":{},\"action\":{}}}",
                json_escape(&m.source),
                m.line,
                json_escape(&m.pattern),
                json_escape(&m.action)
            )
        })
        .unwrap_or("null".into());
    format!(
        "{{\"path\":{},\"is_dir\":{},\"ignored\":{},\"last_match\":{},\"matching_rules\":[{}]}}",
        json_escape(&r.path),
        r.is_dir,
        r.ignored,
        last,
        matches
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_nested_negation_and_directories() {
        let mut s = RuleStack::default();
        s.add_file("root", "", "build/\n!build/keep.txt");
        s.add_file("nested", "build", "!keep.txt");
        assert!(!s.evaluate("build/keep.txt", false).ignored);
        assert!(s.evaluate("build/drop.txt", false).ignored);
        assert!(s.evaluate("build", true).ignored)
    }
    #[test]
    fn escaped_paths_anchor_and_diagnostics() {
        let mut s = RuleStack::default();
        let d = s.add_file("x", "", "/a/**/x?.[ch]\n\\!literal\nname\\*\n[bad\ntrail\\");
        assert_eq!(d.len(), 2);
        assert!(s.evaluate("a/b/x1.c", false).ignored);
        assert!(!s.evaluate("else/a/b/x1.c", false).ignored);
        assert!(s.evaluate("!literal", false).ignored);
        assert!(s.evaluate("name*", false).ignored);
        assert!(!s.evaluate("nameX", false).ignored)
    }
    #[test]
    fn nested_file_provenance_and_last_rule_win() {
        let mut s = RuleStack::default();
        s.add_file(".gitignore", "", "*.log\n!keep.log");
        s.add_file("sub/.gitignore", "sub", "keep.log\n!special.log");
        let result = s.evaluate("sub/keep.log", false);
        assert!(result.ignored);
        assert_eq!(result.last_match.unwrap().source, "sub/.gitignore");
        let result = s.evaluate("sub/special.log", false);
        assert!(!result.ignored);
        assert_eq!(result.last_match.unwrap().line, 2)
    }
}
