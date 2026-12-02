//! Predicate syntax and parser for the command-line pruning planner.
//!
//! Grammar (case-insensitive keywords):
//! `expr := or_expr`; `or_expr := and_expr (OR and_expr)*`;
//! `and_expr := atom (AND atom)*`; `atom := '(' expr ')' | ident comparison scalar
//! | ident IS [NOT] NULL`. Comparisons are `=`, `!=`, `<>`, `<`, `<=`, `>` and `>=`.
//! String literals use single or double quotes, with backslash escapes.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    Compare {
        column: String,
        op: CompareOp,
        value: Scalar,
    },
    IsNull {
        column: String,
        negated: bool,
    },
    And(Box<Predicate>, Box<Predicate>),
    Or(Box<Predicate>, Box<Predicate>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Value(Scalar),
    And,
    Or,
    Is,
    Not,
    Null,
    LParen,
    RParen,
    Op(CompareOp),
    End,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

fn error(offset: usize, message: impl Into<String>) -> ParseError {
    ParseError {
        offset,
        message: message.into(),
    }
}

fn lex(input: &str) -> Result<Vec<Token>, ParseError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let kind = match bytes[i] {
            b'(' => {
                i += 1;
                TokenKind::LParen
            }
            b')' => {
                i += 1;
                TokenKind::RParen
            }
            b'=' => {
                i += 1;
                TokenKind::Op(CompareOp::Eq)
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                i += 2;
                TokenKind::Op(CompareOp::Ne)
            }
            b'<' => {
                i += 1;
                if bytes.get(i) == Some(&b'=') {
                    i += 1;
                    TokenKind::Op(CompareOp::Le)
                } else if bytes.get(i) == Some(&b'>') {
                    i += 1;
                    TokenKind::Op(CompareOp::Ne)
                } else {
                    TokenKind::Op(CompareOp::Lt)
                }
            }
            b'>' => {
                i += 1;
                if bytes.get(i) == Some(&b'=') {
                    i += 1;
                    TokenKind::Op(CompareOp::Ge)
                } else {
                    TokenKind::Op(CompareOp::Gt)
                }
            }
            b'\'' | b'"' => {
                let quote = bytes[i];
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'\\' {
                        i += 1;
                        let rest = &input[i..];
                        let escaped = rest
                            .chars()
                            .next()
                            .ok_or_else(|| error(start, "unfinished string escape"))?;
                        value.push(match escaped {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        });
                        i += escaped.len_utf8();
                    } else {
                        let rest = &input[i..];
                        let ch = rest
                            .chars()
                            .next()
                            .ok_or_else(|| error(i, "invalid string"))?;
                        value.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(error(start, "unterminated string literal"));
                }
                TokenKind::Value(Scalar::Text(value))
            }
            c if c.is_ascii_digit()
                || (c == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_digit()
                        || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
                {
                    i += 1;
                }
                let text = &input[start..i];
                let value = text
                    .parse::<f64>()
                    .map_err(|_| error(start, "invalid numeric literal"))?;
                if !value.is_finite() {
                    return Err(error(start, "numeric literal must be finite"));
                }
                TokenKind::Value(Scalar::Number(value))
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'.'))
                {
                    i += 1;
                }
                let word = &input[start..i];
                match word.to_ascii_uppercase().as_str() {
                    "AND" => TokenKind::And,
                    "OR" => TokenKind::Or,
                    "IS" => TokenKind::Is,
                    "NOT" => TokenKind::Not,
                    "NULL" => TokenKind::Null,
                    "TRUE" => TokenKind::Value(Scalar::Bool(true)),
                    "FALSE" => TokenKind::Value(Scalar::Bool(false)),
                    _ => TokenKind::Ident(word.to_string()),
                }
            }
            _ => return Err(error(i, "unexpected character")),
        };
        tokens.push(Token {
            kind,
            offset: start,
        });
    }
    tokens.push(Token {
        kind: TokenKind::End,
        offset: input.len(),
    });
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn current(&self) -> &Token {
        &self.tokens[self.pos]
    }
    fn take(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        self.pos += 1;
        t
    }

    fn parse_or(&mut self) -> Result<Predicate, ParseError> {
        let mut left = self.parse_and()?;
        while self.current().kind == TokenKind::Or {
            self.take();
            left = Predicate::Or(Box::new(left), Box::new(self.parse_and()?));
        }
        Ok(left)
    }
    fn parse_and(&mut self) -> Result<Predicate, ParseError> {
        let mut left = self.parse_atom()?;
        while self.current().kind == TokenKind::And {
            self.take();
            left = Predicate::And(Box::new(left), Box::new(self.parse_atom()?));
        }
        Ok(left)
    }
    fn parse_atom(&mut self) -> Result<Predicate, ParseError> {
        if self.current().kind == TokenKind::LParen {
            let offset = self.take().offset;
            if self.depth >= 128 {
                return Err(error(offset, "parenthesis nesting exceeds 128 levels"));
            }
            self.depth += 1;
            let parsed = self.parse_or();
            self.depth -= 1;
            let predicate = parsed?;
            if self.current().kind != TokenKind::RParen {
                return Err(error(self.current().offset, "expected ')'"));
            }
            self.take();
            return Ok(predicate);
        }
        let column_token = self.take();
        let column = match column_token.kind {
            TokenKind::Ident(s) => s,
            _ => return Err(error(column_token.offset, "expected column name")),
        };
        if self.current().kind == TokenKind::Is {
            self.take();
            let negated = if self.current().kind == TokenKind::Not {
                self.take();
                true
            } else {
                false
            };
            if self.current().kind != TokenKind::Null {
                return Err(error(self.current().offset, "expected NULL after IS"));
            }
            self.take();
            return Ok(Predicate::IsNull { column, negated });
        }
        let op_token = self.take();
        let op = match op_token.kind {
            TokenKind::Op(op) => op,
            _ => {
                return Err(error(
                    op_token.offset,
                    "expected comparison operator or IS NULL",
                ))
            }
        };
        let value_token = self.take();
        let value = match value_token.kind {
            TokenKind::Value(value) => value,
            _ => return Err(error(value_token.offset, "expected scalar literal")),
        };
        Ok(Predicate::Compare { column, op, value })
    }
}

/// Parse a predicate expression. AND binds more tightly than OR.
pub fn parse(input: &str) -> Result<Predicate, ParseError> {
    if input.len() > 16 * 1024 {
        return Err(error(0, "predicate exceeds 16384-byte limit"));
    }
    let tokens = lex(input)?;
    if tokens.len() > 4097 {
        return Err(error(0, "predicate exceeds 4096-token limit"));
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let result = parser.parse_or()?;
    if parser.current().kind != TokenKind::End {
        return Err(error(
            parser.current().offset,
            "unexpected token after predicate",
        ));
    }
    Ok(result)
}
