use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

/// Scalar expressions over wrapping signed 64-bit integers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Expr {
    Const(i64),
    Var(String),
    Neg(Box<Expr>),
    Add(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
}

impl Expr {
    pub fn eval(&self, variables: &HashMap<String, i64>) -> Result<i64, EvalError> {
        match self {
            Self::Const(value) => Ok(*value),
            Self::Var(name) => variables
                .get(name)
                .copied()
                .ok_or_else(|| EvalError::MissingVariable(name.clone())),
            Self::Neg(expression) => Ok(expression.eval(variables)?.wrapping_neg()),
            Self::Add(left, right) => {
                Ok(left.eval(variables)?.wrapping_add(right.eval(variables)?))
            }
            Self::Mul(left, right) => {
                Ok(left.eval(variables)?.wrapping_mul(right.eval(variables)?))
            }
        }
    }

    pub fn parse(input: &str) -> Result<Self, ParseError> {
        parse(input)
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Const(value) => write!(f, "{value}"),
            Self::Var(name) => f.write_str(name),
            Self::Neg(expression) => write!(f, "(-{expression})"),
            Self::Add(left, right) => write!(f, "({left} + {right})"),
            Self::Mul(left, right) => write!(f, "({left} * {right})"),
        }
    }
}

impl FromStr for Expr {
    type Err = ParseError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse(input)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalError {
    MissingVariable(String),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingVariable(name) => write!(f, "missing value for variable `{name}`"),
        }
    }
}

impl std::error::Error for EvalError {}

pub fn parse(input: &str) -> Result<Expr, ParseError> {
    let tokens = lex(input)?;
    let mut parser = Parser {
        tokens,
        position: 0,
    };
    let expression = parser.parse_add()?;
    if !matches!(parser.peek().kind, TokenKind::End) {
        return Err(ParseError::new(
            parser.peek().offset,
            "unexpected token after expression",
        ));
    }
    Ok(expression)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Number(u128),
    Ident(String),
    Plus,
    Star,
    Minus,
    LeftParen,
    RightParen,
    End,
}

fn lex(input: &str) -> Result<Vec<Token>, ParseError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let byte = bytes[position];
        if byte.is_ascii_whitespace() {
            position += 1;
            continue;
        }

        let offset = position;
        let kind = match byte {
            b'0'..=b'9' => {
                let mut value = 0_u128;
                while position < bytes.len() && bytes[position].is_ascii_digit() {
                    value = value
                        .checked_mul(10)
                        .and_then(|n| n.checked_add(u128::from(bytes[position] - b'0')))
                        .ok_or_else(|| ParseError::new(offset, "integer literal is too large"))?;
                    position += 1;
                }
                tokens.push(Token {
                    kind: TokenKind::Number(value),
                    offset,
                });
                continue;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                position += 1;
                while position < bytes.len()
                    && (bytes[position].is_ascii_alphanumeric() || bytes[position] == b'_')
                {
                    position += 1;
                }
                let name = input[offset..position].to_owned();
                tokens.push(Token {
                    kind: TokenKind::Ident(name),
                    offset,
                });
                continue;
            }
            b'+' => TokenKind::Plus,
            b'*' => TokenKind::Star,
            b'-' => TokenKind::Minus,
            b'(' => TokenKind::LeftParen,
            b')' => TokenKind::RightParen,
            _ => {
                let character = input[offset..].chars().next().unwrap_or_default();
                return Err(ParseError::new(
                    offset,
                    format!("unexpected character `{character}`"),
                ));
            }
        };
        position += 1;
        tokens.push(Token { kind, offset });
    }
    tokens.push(Token {
        kind: TokenKind::End,
        offset: input.len(),
    });
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    position: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.position]
    }

    fn take(&mut self) -> Token {
        let token = self.tokens[self.position].clone();
        self.position += 1;
        token
    }

    fn parse_add(&mut self) -> Result<Expr, ParseError> {
        let mut expression = self.parse_mul()?;
        while matches!(self.peek().kind, TokenKind::Plus) {
            self.take();
            expression = Expr::Add(Box::new(expression), Box::new(self.parse_mul()?));
        }
        Ok(expression)
    }

    fn parse_mul(&mut self) -> Result<Expr, ParseError> {
        let mut expression = self.parse_unary()?;
        while matches!(self.peek().kind, TokenKind::Star) {
            self.take();
            expression = Expr::Mul(Box::new(expression), Box::new(self.parse_unary()?));
        }
        Ok(expression)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if matches!(self.peek().kind, TokenKind::Minus) {
            self.take();
            if let TokenKind::Number(magnitude) = &self.peek().kind {
                let magnitude = *magnitude;
                let number = self.take();
                let min_magnitude = (i64::MAX as u128) + 1;
                if magnitude > min_magnitude {
                    return Err(ParseError::new(
                        number.offset,
                        "integer literal is out of i64 range",
                    ));
                }
                if magnitude == min_magnitude {
                    return Ok(Expr::Const(i64::MIN));
                }
                return Ok(Expr::Const(-(magnitude as i64)));
            }
            let expression = self.parse_unary()?;
            return Ok(Expr::Neg(Box::new(expression)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<Expr, ParseError> {
        let token = self.take();
        match token.kind {
            TokenKind::Number(value) if value <= i64::MAX as u128 => Ok(Expr::Const(value as i64)),
            TokenKind::Number(_) => Err(ParseError::new(
                token.offset,
                "integer literal is out of i64 range",
            )),
            TokenKind::Ident(name) => Ok(Expr::Var(name)),
            TokenKind::LeftParen => {
                let expression = self.parse_add()?;
                if matches!(self.peek().kind, TokenKind::RightParen) {
                    self.take();
                    Ok(expression)
                } else {
                    Err(ParseError::new(self.peek().offset, "expected `)`"))
                }
            }
            _ => Err(ParseError::new(token.offset, "expected an expression")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, EvalError, Expr};
    use std::collections::HashMap;

    #[test]
    fn parses_precedence_and_round_trips_display() {
        let expression = parse("a + 2 * -(b + 1)").expect("valid expression");
        assert_eq!(parse(&expression.to_string()).unwrap(), expression);
        assert!(matches!(expression, Expr::Add(_, _)));
    }

    #[test]
    fn evaluates_with_wrapping_i64_arithmetic() {
        let expression = parse("9223372036854775807 + 1 * -2").unwrap();
        assert_eq!(
            expression.eval(&HashMap::new()).unwrap(),
            i64::MAX.wrapping_add(-2)
        );
        assert_eq!(
            parse("-9223372036854775808").unwrap(),
            Expr::Const(i64::MIN)
        );
        assert_eq!(
            parse("-9223372036854775808 * -1")
                .unwrap()
                .eval(&HashMap::new())
                .unwrap(),
            i64::MIN
        );
        let negated = parse("-x").unwrap();
        assert_eq!(negated, Expr::Neg(Box::new(Expr::Var("x".to_owned()))));
        assert_eq!(
            negated
                .eval(&HashMap::from([("x".to_owned(), i64::MIN)]))
                .unwrap(),
            i64::MIN
        );
    }

    #[test]
    fn reports_invalid_input_and_missing_variables() {
        assert!(parse("x +").is_err());
        assert!(parse("9223372036854775808").is_err());
        assert_eq!(
            parse("x").unwrap().eval(&HashMap::new()),
            Err(EvalError::MissingVariable("x".to_owned()))
        );
    }
}
