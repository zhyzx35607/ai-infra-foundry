use serde::Serialize;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Dialect {
    pub quote_pairs: Vec<(char, char)>,
    pub backslash_escapes: bool,
    pub dollar_quotes: bool,
    pub nested_block_comments: bool,
    pub case_insensitive_keywords: bool,
    pub keywords: HashSet<String>,
}

impl Default for Dialect {
    fn default() -> Self {
        Self {
            quote_pairs: vec![('\'', '\''), ('"', '"'), ('`', '`'), ('[', ']')],
            backslash_escapes: false,
            dollar_quotes: true,
            nested_block_comments: false,
            case_insensitive_keywords: true,
            keywords: [
                "SELECT",
                "FROM",
                "WHERE",
                "INSERT",
                "INTO",
                "VALUES",
                "UPDATE",
                "SET",
                "DELETE",
                "CREATE",
                "TABLE",
                "AS",
                "JOIN",
                "ON",
                "AND",
                "OR",
                "NOT",
                "NULL",
                "IS",
                "ORDER",
                "BY",
                "GROUP",
                "LIMIT",
                "WITH",
                "RETURNING",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }
    }
}

impl Dialect {
    fn keyword(&self, word: &str) -> bool {
        if self.case_insensitive_keywords {
            self.keywords.contains(&word.to_uppercase())
        } else {
            self.keywords.contains(word)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Identifier,
    Keyword,
    Number,
    String,
    QuotedIdentifier,
    Comment,
    Operator,
    Punctuation,
    Parameter,
    Incomplete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
    pub span: Span,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn lex(source: &str, dialect: &Dialect) -> Lexed {
    let mut lexer = Lexer {
        source,
        dialect,
        pos: 0,
    };
    let mut result = Lexed::default();
    while lexer.pos < source.len() {
        let next = lexer.run_one();
        result.tokens.extend(next.tokens);
        result.diagnostics.extend(next.diagnostics);
    }
    result
}

/// Accepts arbitrary input chunks and yields tokens once a whitespace boundary
/// makes their source text stable. Call `finish` to flush the final chunk.
pub struct StreamingLexer {
    source: String,
    dialect: Dialect,
    emitted_end: usize,
}

impl StreamingLexer {
    pub fn new(dialect: Dialect) -> Self {
        Self {
            source: String::new(),
            dialect,
            emitted_end: 0,
        }
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<Token> {
        self.source.push_str(chunk);
        let safe_end = self
            .source
            .char_indices()
            .filter(|(_, ch)| ch.is_whitespace())
            .map(|(at, ch)| at + ch.len_utf8())
            .next_back()
            .unwrap_or(0);
        self.take_completed(safe_end)
    }

    pub fn finish(&mut self) -> Lexed {
        let mut result = lex(&self.source, &self.dialect);
        result
            .tokens
            .retain(|token| token.span.start >= self.emitted_end);
        result
            .diagnostics
            .retain(|diagnostic| diagnostic.span.start >= self.emitted_end);
        self.emitted_end = self.source.len();
        result
    }

    fn take_completed(&mut self, safe_end: usize) -> Vec<Token> {
        let lexed = lex(&self.source, &self.dialect);
        let tokens = lexed
            .tokens
            .into_iter()
            .filter(|token| {
                token.span.start >= self.emitted_end
                    && token.span.end <= safe_end
                    && token.kind != TokenKind::Incomplete
            })
            .collect::<Vec<_>>();
        if let Some(token) = tokens.last() {
            self.emitted_end = token.span.end;
        }
        tokens
    }
}

struct Lexer<'a> {
    source: &'a str,
    dialect: &'a Dialect,
    pos: usize,
}

impl Lexer<'_> {
    fn run_one(&mut self) -> Lexed {
        let mut result = Lexed::default();
        while self.pos < self.source.len() {
            let rest = &self.source[self.pos..];
            let ch = rest
                .chars()
                .next()
                .expect("position is on a character boundary");
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
                continue;
            }
            let start = self.pos;
            if rest.starts_with("--") {
                self.pos += 2;
                while self.pos < self.source.len() && !self.source[self.pos..].starts_with('\n') {
                    self.advance();
                }
                self.push(&mut result, TokenKind::Comment, start, self.pos);
            } else if rest.starts_with("/*") {
                self.block_comment(&mut result, start);
            } else if self.dialect.dollar_quotes
                && ch == '$'
                && self.dollar_quote(&mut result, start)
            {
            } else if let Some((open, close)) = self
                .dialect
                .quote_pairs
                .iter()
                .find(|(open, _)| *open == ch)
                .copied()
            {
                self.quoted(&mut result, start, open, close);
            } else if is_ident_start(ch) {
                self.advance();
                while self.pos < self.source.len()
                    && is_ident_continue(self.source[self.pos..].chars().next().unwrap())
                {
                    self.advance();
                }
                let word = &self.source[start..self.pos];
                self.push(
                    &mut result,
                    if self.dialect.keyword(word) {
                        TokenKind::Keyword
                    } else {
                        TokenKind::Identifier
                    },
                    start,
                    self.pos,
                );
            } else if ch.is_ascii_digit() {
                self.number();
                self.push(&mut result, TokenKind::Number, start, self.pos);
            } else if ch == '?' || ch == ':' || ch == '@' || ch == '$' {
                self.advance();
                if self.pos < self.source.len()
                    && is_ident_start(self.source[self.pos..].chars().next().unwrap())
                {
                    while self.pos < self.source.len()
                        && is_ident_continue(self.source[self.pos..].chars().next().unwrap())
                    {
                        self.advance();
                    }
                }
                self.push(&mut result, TokenKind::Parameter, start, self.pos);
            } else if ",;().".contains(ch) {
                self.advance();
                self.push(&mut result, TokenKind::Punctuation, start, self.pos);
            } else {
                self.advance();
                while self.pos < self.source.len()
                    && is_operator(self.source[self.pos..].chars().next().unwrap())
                {
                    self.advance();
                }
                self.push(&mut result, TokenKind::Operator, start, self.pos);
            }
            return result;
        }
        result
    }

    fn advance(&mut self) {
        self.pos += self.source[self.pos..].chars().next().unwrap().len_utf8();
    }
    fn push(&self, out: &mut Lexed, kind: TokenKind, start: usize, end: usize) {
        out.tokens.push(Token {
            kind,
            text: self.source[start..end].into(),
            span: Span { start, end },
        });
    }
    fn incomplete(&self, out: &mut Lexed, start: usize, message: &str) {
        self.push(out, TokenKind::Incomplete, start, self.pos);
        out.diagnostics.push(Diagnostic {
            kind: "incomplete_input".into(),
            message: message.into(),
            span: Span {
                start,
                end: self.pos,
            },
        });
    }
    fn block_comment(&mut self, out: &mut Lexed, start: usize) {
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos < self.source.len() {
            let rest = &self.source[self.pos..];
            if self.dialect.nested_block_comments && rest.starts_with("/*") {
                self.pos += 2;
                depth += 1;
            } else if rest.starts_with("*/") {
                self.pos += 2;
                depth -= 1;
                if depth == 0 {
                    self.push(out, TokenKind::Comment, start, self.pos);
                    return;
                }
            } else {
                self.advance();
            }
        }
        self.incomplete(out, start, "unterminated block comment");
    }
    fn quoted(&mut self, out: &mut Lexed, start: usize, _open: char, close: char) {
        self.advance();
        while self.pos < self.source.len() {
            let ch = self.source[self.pos..].chars().next().unwrap();
            if ch == close {
                self.advance();
                if self.pos < self.source.len() && self.source[self.pos..].starts_with(close) {
                    self.advance();
                    continue;
                }
                let kind = if close == '\'' {
                    TokenKind::String
                } else {
                    TokenKind::QuotedIdentifier
                };
                self.push(out, kind, start, self.pos);
                return;
            }
            if ch == '\\' && self.dialect.backslash_escapes {
                self.advance();
                if self.pos < self.source.len() {
                    self.advance();
                }
            } else {
                self.advance();
            }
        }
        self.incomplete(out, start, "unterminated quoted form");
    }
    fn dollar_quote(&mut self, out: &mut Lexed, start: usize) -> bool {
        let tail = &self.source[self.pos..];
        let Some(end_tag) = tail[1..].find('$').map(|i| i + 1) else {
            return false;
        };
        let tag = &tail[..=end_tag];
        if !tag[1..tag.len() - 1]
            .chars()
            .all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            return false;
        }
        self.pos += tag.len();
        if let Some(end) = self.source[self.pos..].find(tag) {
            self.pos += end + tag.len();
            self.push(out, TokenKind::String, start, self.pos);
        } else {
            self.pos = self.source.len();
            self.incomplete(out, start, "unterminated dollar-quoted string");
        }
        true
    }
    fn number(&mut self) {
        while self.pos < self.source.len() && self.source.as_bytes()[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.source.as_bytes().get(self.pos) == Some(&b'.')
            && self
                .source
                .as_bytes()
                .get(self.pos + 1)
                .is_some_and(u8::is_ascii_digit)
        {
            self.pos += 1;
            while self.pos < self.source.len() && self.source.as_bytes()[self.pos].is_ascii_digit()
            {
                self.pos += 1;
            }
        }
        if self
            .source
            .as_bytes()
            .get(self.pos)
            .is_some_and(|b| *b == b'e' || *b == b'E')
        {
            let mut exp = self.pos + 1;
            if self
                .source
                .as_bytes()
                .get(exp)
                .is_some_and(|b| *b == b'+' || *b == b'-')
            {
                exp += 1;
            }
            if self
                .source
                .as_bytes()
                .get(exp)
                .is_some_and(u8::is_ascii_digit)
            {
                self.pos = exp + 1;
                while self.pos < self.source.len()
                    && self.source.as_bytes()[self.pos].is_ascii_digit()
                {
                    self.pos += 1;
                }
            }
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}
fn is_ident_continue(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit() || c == '$'
}
fn is_operator(c: char) -> bool {
    "=<>!+-*/%|&^~:".contains(c)
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

#[derive(Clone, Debug)]
pub struct IncrementalLexer {
    source: String,
    dialect: Dialect,
    lexed: Lexed,
    reused_tokens: usize,
}

impl IncrementalLexer {
    pub fn new(source: impl Into<String>, dialect: Dialect) -> Self {
        let source = source.into();
        let lexed = lex(&source, &dialect);
        Self {
            source,
            dialect,
            lexed,
            reused_tokens: 0,
        }
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn lexed(&self) -> &Lexed {
        &self.lexed
    }
    pub fn reused_tokens(&self) -> usize {
        self.reused_tokens
    }
    pub fn apply_edit(&mut self, edit: Edit) -> Result<(), String> {
        if edit.start > edit.end
            || edit.end > self.source.len()
            || !self.source.is_char_boundary(edit.start)
            || !self.source.is_char_boundary(edit.end)
        {
            return Err(
                "edit range must be ordered UTF-8 byte boundaries within the source".into(),
            );
        }
        let old_source = self.source.clone();
        let old = self.lexed.clone();
        self.source
            .replace_range(edit.start..edit.end, &edit.replacement);
        let delta = edit.replacement.len() as isize - (edit.end - edit.start) as isize;
        let start_index = old
            .tokens
            .iter()
            .rposition(|t| t.span.start <= edit.start)
            .unwrap_or(0);
        let restart = old
            .tokens
            .get(start_index)
            .map_or(edit.start, |t| t.span.start);
        let shifted_edit_end = (edit.start + edit.replacement.len()) as isize;
        let mut lexer = Lexer {
            source: &self.source,
            dialect: &self.dialect,
            pos: restart,
        };
        let mut fresh = Vec::new();
        let mut diagnostics = old
            .diagnostics
            .iter()
            .filter(|d| d.span.end <= restart)
            .cloned()
            .collect::<Vec<_>>();
        let mut convergence = None;
        while lexer.pos < self.source.len() {
            let before = lexer.pos;
            let mut one = Lexer {
                source: &self.source,
                dialect: &self.dialect,
                pos: before,
            }
            .run_one();
            if one.tokens.is_empty() {
                break;
            }
            let token = one.tokens.remove(0);
            lexer.pos = token.span.end;
            let candidate_old = old.tokens.iter().position(|t| {
                t.span.start as isize == token.span.start as isize - delta
                    && t.span.start >= edit.end
            });
            if token.span.start as isize >= shifted_edit_end {
                if let Some(index) = candidate_old {
                    if equivalent(&token, &old.tokens[index])
                        && self.source[token.span.start..]
                            == old_source[old.tokens[index].span.start..]
                    {
                        convergence = Some((index, fresh.len()));
                        break;
                    }
                }
            }
            fresh.push(token);
            diagnostics.extend(one.diagnostics);
        }
        self.reused_tokens = 0;
        let mut tokens = old.tokens[..start_index].to_vec();
        tokens.extend(fresh);
        if let Some((old_index, _)) = convergence {
            self.reused_tokens = old.tokens.len() - old_index;
            tokens.extend(old.tokens[old_index..].iter().cloned().map(|mut t| {
                t.span.start = (t.span.start as isize + delta) as usize;
                t.span.end = (t.span.end as isize + delta) as usize;
                t
            }));
            diagnostics.extend(
                old.diagnostics
                    .iter()
                    .filter(|d| d.span.start >= old.tokens[old_index].span.start)
                    .cloned()
                    .map(|mut d| {
                        d.span.start = (d.span.start as isize + delta) as usize;
                        d.span.end = (d.span.end as isize + delta) as usize;
                        d
                    }),
            );
        } else if lexer.pos < self.source.len() {
        }
        if convergence.is_none() {
            let suffix = lex(&self.source[restart..], &self.dialect);
            let mut complete = old.tokens[..start_index].to_vec();
            complete.extend(suffix.tokens.into_iter().map(|mut t| {
                t.span.start += restart;
                t.span.end += restart;
                t
            }));
            tokens = complete;
            diagnostics = old
                .diagnostics
                .iter()
                .filter(|d| d.span.end <= restart)
                .cloned()
                .collect();
            diagnostics.extend(suffix.diagnostics.into_iter().map(|mut d| {
                d.span.start += restart;
                d.span.end += restart;
                d
            }));
        }
        self.lexed = Lexed {
            tokens,
            diagnostics,
        };
        Ok(())
    }
}

fn equivalent(a: &Token, b: &Token) -> bool {
    a.kind == b.kind && a.text == b.text
}
