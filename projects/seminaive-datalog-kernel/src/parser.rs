use crate::ast::{Atom, Program, Query, Rule, Term};
use std::collections::{HashMap, HashSet};
use std::fmt;

const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_TOKENS: usize = 100_000;
const MAX_IDENTIFIER_BYTES: usize = 128;
const MAX_STRING_BYTES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl ParseError {
    fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Identifier(String),
    Number(String),
    String(String),
    LeftParen,
    RightParen,
    Comma,
    Dot,
    RuleSeparator,
    QueryPrefix,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

pub fn parse_program(input: &str) -> Result<Program, ParseError> {
    let mut parser = Parser::new(input)?;
    let mut program = Program {
        facts: Vec::new(),
        rules: Vec::new(),
    };
    let mut arities = HashMap::new();

    while !matches!(parser.peek().kind, TokenKind::End) {
        if matches!(parser.peek().kind, TokenKind::QueryPrefix) {
            return Err(ParseError::new(
                parser.peek().offset,
                "queries are not allowed in a program",
            ));
        }

        let head = parser.parse_atom()?;
        parser.record_arity(&head, &mut arities)?;
        if parser.consume_if(|kind| matches!(kind, TokenKind::RuleSeparator)) {
            let mut body = Vec::new();
            loop {
                let atom = parser.parse_atom()?;
                parser.record_arity(&atom, &mut arities)?;
                body.push(atom);
                if !parser.consume_if(|kind| matches!(kind, TokenKind::Comma)) {
                    break;
                }
            }
            parser.expect(
                |kind| matches!(kind, TokenKind::Dot),
                "expected `.` after rule",
            )?;
            validate_rule_safety(&head, &body, parser.previous_offset())?;
            program.rules.push(Rule { head, body });
        } else {
            parser.expect(
                |kind| matches!(kind, TokenKind::Dot),
                "expected `.` after fact",
            )?;
            if head
                .terms
                .iter()
                .any(|term| matches!(term, Term::Variable(_)))
            {
                return Err(ParseError::new(
                    parser.previous_offset(),
                    "facts cannot contain variables",
                ));
            }
            program.facts.push(head);
        }
    }

    Ok(program)
}

pub fn parse_query(input: &str) -> Result<Query, ParseError> {
    let mut parser = Parser::new(input)?;
    parser.expect(
        |kind| matches!(kind, TokenKind::QueryPrefix),
        "expected `?-` query prefix",
    )?;
    let atom = parser.parse_atom()?;
    parser.expect(
        |kind| matches!(kind, TokenKind::Dot),
        "expected `.` after query",
    )?;
    parser.expect(
        |kind| matches!(kind, TokenKind::End),
        "unexpected input after query",
    )?;
    Ok(Query { atom })
}

pub fn validate_query_arity(program: &Program, query: &Query) -> Result<(), ParseError> {
    let mut arities = HashMap::new();
    for atom in &program.facts {
        insert_arity(&mut arities, atom)?;
    }
    for rule in &program.rules {
        insert_arity(&mut arities, &rule.head)?;
        for atom in &rule.body {
            insert_arity(&mut arities, atom)?;
        }
    }
    if let Some(expected) = arities.get(&query.atom.predicate) {
        if *expected != query.atom.terms.len() {
            return Err(ParseError::new(
                0,
                format!(
                    "predicate `{}` has arity {}, query uses arity {}",
                    query.atom.predicate,
                    expected,
                    query.atom.terms.len()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_rule_safety(head: &Atom, body: &[Atom], offset: usize) -> Result<(), ParseError> {
    let body_variables: HashSet<&str> = body
        .iter()
        .flat_map(|atom| atom.terms.iter())
        .filter_map(|term| match term {
            Term::Variable(name) => Some(name.as_str()),
            Term::Constant(_) => None,
        })
        .collect();
    for term in &head.terms {
        if let Term::Variable(name) = term {
            if !body_variables.contains(name.as_str()) {
                return Err(ParseError::new(
                    offset,
                    format!("unsafe rule: head variable `{name}` is absent from the body"),
                ));
            }
        }
    }
    Ok(())
}

fn insert_arity(arities: &mut HashMap<String, usize>, atom: &Atom) -> Result<(), ParseError> {
    match arities.get(&atom.predicate) {
        Some(expected) if *expected != atom.terms.len() => Err(ParseError::new(
            0,
            format!(
                "predicate `{}` is used with arities {} and {}",
                atom.predicate,
                expected,
                atom.terms.len()
            ),
        )),
        Some(_) => Ok(()),
        None => {
            arities.insert(atom.predicate.clone(), atom.terms.len());
            Ok(())
        }
    }
}

struct Parser {
    tokens: Vec<Token>,
    cursor: usize,
}

impl Parser {
    fn new(input: &str) -> Result<Self, ParseError> {
        if input.len() > MAX_INPUT_BYTES {
            return Err(ParseError::new(
                MAX_INPUT_BYTES,
                format!("input exceeds {MAX_INPUT_BYTES} bytes"),
            ));
        }
        Ok(Self {
            tokens: tokenize(input)?,
            cursor: 0,
        })
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.cursor]
    }

    fn previous_offset(&self) -> usize {
        self.tokens[self.cursor.saturating_sub(1)].offset
    }

    fn consume_if(&mut self, predicate: impl FnOnce(&TokenKind) -> bool) -> bool {
        if predicate(&self.peek().kind) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn expect(
        &mut self,
        predicate: impl FnOnce(&TokenKind) -> bool,
        message: &str,
    ) -> Result<Token, ParseError> {
        let token = self.peek().clone();
        if predicate(&token.kind) {
            self.cursor += 1;
            Ok(token)
        } else {
            Err(ParseError::new(token.offset, message))
        }
    }

    fn parse_atom(&mut self) -> Result<Atom, ParseError> {
        let predicate_token = self.expect(
            |kind| matches!(kind, TokenKind::Identifier(_)),
            "expected predicate name",
        )?;
        let TokenKind::Identifier(predicate) = predicate_token.kind else {
            unreachable!("expect checked the token kind")
        };
        if predicate.starts_with('_') || predicate.chars().next().is_some_and(char::is_uppercase) {
            return Err(ParseError::new(
                predicate_token.offset,
                "predicate names must begin with a lowercase letter",
            ));
        }
        self.expect(
            |kind| matches!(kind, TokenKind::LeftParen),
            "expected `(` after predicate name",
        )?;
        let mut terms = Vec::new();
        if !self.consume_if(|kind| matches!(kind, TokenKind::RightParen)) {
            loop {
                terms.push(self.parse_term()?);
                if self.consume_if(|kind| matches!(kind, TokenKind::RightParen)) {
                    break;
                }
                self.expect(
                    |kind| matches!(kind, TokenKind::Comma),
                    "expected `,` or `)` in atom",
                )?;
            }
        }
        Ok(Atom { predicate, terms })
    }

    fn parse_term(&mut self) -> Result<Term, ParseError> {
        let token = self.peek().clone();
        self.cursor += 1;
        match token.kind {
            TokenKind::Identifier(value) => {
                if value == "_" {
                    Err(ParseError::new(
                        token.offset,
                        "anonymous `_` variables are not supported",
                    ))
                } else if value.starts_with('_')
                    || value.chars().next().is_some_and(char::is_uppercase)
                {
                    Ok(Term::Variable(value))
                } else {
                    Ok(Term::Constant(value))
                }
            }
            TokenKind::Number(value) | TokenKind::String(value) => Ok(Term::Constant(value)),
            _ => Err(ParseError::new(
                token.offset,
                "expected scalar or variable term",
            )),
        }
    }

    fn record_arity(
        &self,
        atom: &Atom,
        arities: &mut HashMap<String, usize>,
    ) -> Result<(), ParseError> {
        insert_arity(arities, atom).map_err(|mut error| {
            error.offset = self.previous_offset();
            error
        })
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, ParseError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte.is_ascii_whitespace() {
            cursor += 1;
            continue;
        }
        if byte == b'%' {
            while cursor < bytes.len() && bytes[cursor] != b'\n' {
                cursor += 1;
            }
            continue;
        }

        let offset = cursor;
        let kind = match byte {
            b'(' => {
                cursor += 1;
                TokenKind::LeftParen
            }
            b')' => {
                cursor += 1;
                TokenKind::RightParen
            }
            b',' => {
                cursor += 1;
                TokenKind::Comma
            }
            b'.' => {
                cursor += 1;
                TokenKind::Dot
            }
            b':' if bytes.get(cursor + 1) == Some(&b'-') => {
                cursor += 2;
                TokenKind::RuleSeparator
            }
            b'?' if bytes.get(cursor + 1) == Some(&b'-') => {
                cursor += 2;
                TokenKind::QueryPrefix
            }
            b'"' => {
                let (value, next_cursor) = read_string(bytes, cursor)?;
                cursor = next_cursor;
                TokenKind::String(value)
            }
            b'-' if bytes.get(cursor + 1).is_some_and(u8::is_ascii_digit) => {
                let (value, next_cursor) = read_number(bytes, cursor);
                cursor = next_cursor;
                TokenKind::Number(value)
            }
            b'0'..=b'9' => {
                let (value, next_cursor) = read_number(bytes, cursor);
                cursor = next_cursor;
                TokenKind::Number(value)
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let (value, next_cursor) = read_identifier(bytes, cursor);
                cursor = next_cursor;
                if value.len() > MAX_IDENTIFIER_BYTES {
                    return Err(ParseError::new(offset, "identifier exceeds size limit"));
                }
                TokenKind::Identifier(value)
            }
            _ => {
                return Err(ParseError::new(
                    offset,
                    format!("unexpected character `{}`", char::from(byte)),
                ));
            }
        };
        tokens.push(Token { kind, offset });
        if tokens.len() >= MAX_TOKENS {
            return Err(ParseError::new(offset, "token count exceeds parser limit"));
        }
    }
    tokens.push(Token {
        kind: TokenKind::End,
        offset: bytes.len(),
    });
    Ok(tokens)
}

fn read_identifier(bytes: &[u8], start: usize) -> (String, usize) {
    let mut end = start + 1;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    let value = String::from_utf8(bytes[start..end].to_vec())
        .expect("identifier lexer accepts only ASCII bytes");
    (value, end)
}

fn read_number(bytes: &[u8], start: usize) -> (String, usize) {
    let mut end = start;
    if bytes[end] == b'-' {
        end += 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    let value = String::from_utf8(bytes[start..end].to_vec())
        .expect("number lexer accepts only ASCII bytes");
    (value, end)
}

fn read_string(bytes: &[u8], start: usize) -> Result<(String, usize), ParseError> {
    let mut cursor = start + 1;
    let mut value = String::new();
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => return Ok((value, cursor + 1)),
            b'\\' => {
                cursor += 1;
                let Some(escaped) = bytes.get(cursor).copied() else {
                    return Err(ParseError::new(start, "unterminated string escape"));
                };
                let character = match escaped {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    _ => return Err(ParseError::new(cursor, "unsupported string escape")),
                };
                value.push(character);
                cursor += 1;
            }
            byte if byte.is_ascii() => {
                value.push(char::from(byte));
                cursor += 1;
            }
            _ => {
                let tail = std::str::from_utf8(&bytes[cursor..])
                    .expect("input was provided as valid UTF-8");
                let character = tail
                    .chars()
                    .next()
                    .expect("non-empty string suffix has a character");
                value.push(character);
                cursor += character.len_utf8();
            }
        }
        if value.len() > MAX_STRING_BYTES {
            return Err(ParseError::new(start, "string literal exceeds size limit"));
        }
    }
    Err(ParseError::new(start, "unterminated string literal"))
}
