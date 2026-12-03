use crate::{ParseError, UnsupportedSyntax};

const MAX_NESTING_DEPTH: usize = 256;
const MAX_REPEAT: usize = 256;

#[derive(Clone, Debug)]
pub(crate) enum Expr {
    Empty,
    Set(CharSet),
    Concat(Vec<Expr>),
    Alt(Vec<Expr>),
    Repeat(Box<Expr>, usize, Option<usize>),
}

#[derive(Clone, Debug)]
pub(crate) struct CharSet {
    pub(crate) ranges: Vec<(u32, u32)>,
}

impl CharSet {
    fn new(mut ranges: Vec<(u32, u32)>) -> Self {
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut() {
                if start <= last.1.saturating_add(1) {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        Self { ranges: merged }
    }

    fn complement(ranges: Vec<(u32, u32)>) -> Self {
        let excluded = Self::new(ranges).ranges;
        let mut included = Vec::new();
        let mut cursor = 0u32;
        for (start, end) in excluded {
            if cursor < start {
                append_scalar_range(&mut included, cursor, start - 1);
            }
            cursor = end.saturating_add(1);
            if cursor == 0xD800 {
                cursor = 0xE000;
            }
        }
        if cursor <= 0x10FFFF {
            append_scalar_range(&mut included, cursor, 0x10FFFF);
        }
        Self::new(included)
    }
}

fn append_scalar_range(ranges: &mut Vec<(u32, u32)>, start: u32, end: u32) {
    if start > end {
        return;
    }
    if start < 0xD800 && end >= 0xD800 {
        ranges.push((start, 0xD7FF));
        if end >= 0xE000 {
            ranges.push((0xE000, end));
        }
    } else if start <= 0xDFFF && end >= 0xD800 {
        if start < 0xD800 {
            ranges.push((start, 0xD7FF));
        }
        if end > 0xDFFF {
            ranges.push((0xE000, end));
        }
    } else {
        ranges.push((start, end));
    }
}

pub(crate) fn find_unsupported(source: &str) -> Vec<UnsupportedSyntax> {
    let chars: Vec<(usize, char)> = source.char_indices().collect();
    let mut unsupported = Vec::new();
    let mut in_class = false;
    let mut index = 0;

    while index < chars.len() {
        let (offset, current) = chars[index];
        if current == '\\' {
            if let Some((_, escaped)) = chars.get(index + 1).copied() {
                if unsupported_escape(escaped) {
                    unsupported.push(UnsupportedSyntax {
                        byte_offset: offset,
                        syntax: format!("\\{escaped}"),
                        explanation:
                            "this escape is outside the documented regular-expression subset"
                                .to_owned(),
                    });
                }
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }

        if in_class {
            if current == ']' {
                in_class = false;
            }
            index += 1;
            continue;
        }

        if current == '[' {
            in_class = true;
            index += 1;
            continue;
        }
        if current == '(' && chars.get(index + 1).is_some_and(|item| item.1 == '?') {
            unsupported.push(UnsupportedSyntax {
                byte_offset: offset,
                syntax: "(?".to_owned(),
                explanation:
                    "lookaround, inline flags, and other extended group forms are unsupported"
                        .to_owned(),
            });
            index += 2;
            continue;
        }
        if matches!(current, '^' | '$' | '.') {
            let explanation = match current {
                '^' | '$' => "anchors depend on matching context and are unsupported",
                _ => "dot semantics depend on the regex engine and are unsupported",
            };
            unsupported.push(UnsupportedSyntax {
                byte_offset: offset,
                syntax: current.to_string(),
                explanation: explanation.to_owned(),
            });
        }
        if matches!(current, '*' | '+' | '?' | '}')
            && chars
                .get(index + 1)
                .is_some_and(|item| matches!(item.1, '?' | '+'))
        {
            let (modifier_offset, modifier) = chars[index + 1];
            unsupported.push(UnsupportedSyntax {
                byte_offset: modifier_offset,
                syntax: modifier.to_string(),
                explanation: "lazy and possessive quantifier modifiers are unsupported".to_owned(),
            });
        }
        index += 1;
    }

    unsupported
}

fn unsupported_escape(escaped: char) -> bool {
    match escaped {
        'n' | 'r' | 't' | '0' | 'x' => false,
        '1'..='9' | 'A'..='Z' | 'a'..='z' => true,
        _ => false,
    }
}

struct Parser {
    chars: Vec<(usize, char)>,
    index: usize,
    source_len: usize,
    depth: usize,
}

impl Parser {
    fn new(source: &str) -> Self {
        Self {
            chars: source.char_indices().collect(),
            index: 0,
            source_len: source.len(),
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.index).map(|item| item.1)
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.index + 1).map(|item| item.1)
    }

    fn offset(&self) -> usize {
        self.chars
            .get(self.index)
            .map_or(self.source_len, |item| item.0)
    }

    fn take(&mut self) -> Option<char> {
        let current = self.peek()?;
        self.index += 1;
        Some(current)
    }

    fn error(&self, message: &str) -> ParseError {
        ParseError {
            byte_offset: self.offset(),
            message: message.to_owned(),
        }
    }

    fn parse(mut self) -> Result<Expr, ParseError> {
        let expression = self.alternation()?;
        if self.peek().is_some() {
            return Err(self.error("unexpected closing parenthesis or trailing syntax"));
        }
        Ok(expression)
    }

    fn alternation(&mut self) -> Result<Expr, ParseError> {
        let mut alternatives = vec![self.concatenation()?];
        while self.peek() == Some('|') {
            self.take();
            alternatives.push(self.concatenation()?);
        }
        Ok(if alternatives.len() == 1 {
            alternatives.remove(0)
        } else {
            Expr::Alt(alternatives)
        })
    }

    fn concatenation(&mut self) -> Result<Expr, ParseError> {
        let mut parts = Vec::new();
        while !matches!(self.peek(), None | Some(')') | Some('|')) {
            parts.push(self.repetition()?);
        }
        Ok(match parts.len() {
            0 => Expr::Empty,
            1 => parts.remove(0),
            _ => Expr::Concat(parts),
        })
    }

    fn repetition(&mut self) -> Result<Expr, ParseError> {
        let atom = self.atom()?;
        let quantifier_offset = self.offset();
        let repeated = match self.peek() {
            Some('*') => {
                self.take();
                Some((0, None))
            }
            Some('+') => {
                self.take();
                Some((1, None))
            }
            Some('?') => {
                self.take();
                Some((0, Some(1)))
            }
            Some('{') => Some(self.counted_repetition()?),
            _ => None,
        };
        if let Some((minimum, maximum)) = repeated {
            if self
                .peek()
                .is_some_and(|character| matches!(character, '*' | '+' | '?' | '{'))
            {
                return Err(ParseError {
                    byte_offset: quantifier_offset,
                    message: "an atom may have only one quantifier".to_owned(),
                });
            }
            Ok(Expr::Repeat(Box::new(atom), minimum, maximum))
        } else {
            Ok(atom)
        }
    }

    fn counted_repetition(&mut self) -> Result<(usize, Option<usize>), ParseError> {
        let start = self.offset();
        self.take();
        let minimum = self.decimal_count(start)?;
        let maximum = match self.peek() {
            Some('}') => {
                self.take();
                Some(minimum)
            }
            Some(',') => {
                self.take();
                if self.peek() == Some('}') {
                    self.take();
                    None
                } else {
                    let maximum = self.decimal_count(start)?;
                    if self.peek() != Some('}') {
                        return Err(ParseError {
                            byte_offset: self.offset(),
                            message: "expected '}' after repetition bounds".to_owned(),
                        });
                    }
                    self.take();
                    if maximum < minimum {
                        return Err(ParseError {
                            byte_offset: start,
                            message: "repetition maximum is smaller than its minimum".to_owned(),
                        });
                    }
                    Some(maximum)
                }
            }
            _ => {
                return Err(ParseError {
                    byte_offset: self.offset(),
                    message: "expected ',' or '}' after repetition minimum".to_owned(),
                })
            }
        };
        if minimum > MAX_REPEAT || maximum.is_some_and(|count| count > MAX_REPEAT) {
            return Err(ParseError {
                byte_offset: start,
                message: format!("repetition bounds exceed the limit of {MAX_REPEAT}"),
            });
        }
        Ok((minimum, maximum))
    }

    fn decimal_count(&mut self, quantifier_offset: usize) -> Result<usize, ParseError> {
        let mut count = 0usize;
        let mut digits = 0usize;
        while let Some(character @ '0'..='9') = self.peek() {
            self.take();
            digits += 1;
            count = count
                .checked_mul(10)
                .and_then(|value| value.checked_add((character as u8 - b'0') as usize))
                .ok_or_else(|| ParseError {
                    byte_offset: quantifier_offset,
                    message: "repetition bound overflows the supported integer range".to_owned(),
                })?;
        }
        if digits == 0 {
            return Err(ParseError {
                byte_offset: quantifier_offset,
                message: "repetition bounds must contain a decimal count".to_owned(),
            });
        }
        Ok(count)
    }

    fn atom(&mut self) -> Result<Expr, ParseError> {
        let offset = self.offset();
        match self.take() {
            Some('(') => {
                self.depth += 1;
                if self.depth > MAX_NESTING_DEPTH {
                    return Err(ParseError {
                        byte_offset: offset,
                        message: format!("group nesting exceeds the limit of {MAX_NESTING_DEPTH}"),
                    });
                }
                let expression = self.alternation()?;
                if self.peek() != Some(')') {
                    return Err(ParseError {
                        byte_offset: self.source_len,
                        message: "unclosed group".to_owned(),
                    });
                }
                self.take();
                self.depth -= 1;
                Ok(expression)
            }
            Some('[') => self.character_class(offset).map(Expr::Set),
            Some('\\') => self
                .escape()
                .map(|character| Expr::Set(CharSet::new(vec![(character, character)]))),
            Some('*' | '+' | '?' | '{' | '}') => Err(ParseError {
                byte_offset: offset,
                message: "quantifier has no preceding atom".to_owned(),
            }),
            Some(')') => Err(ParseError {
                byte_offset: offset,
                message: "unexpected closing parenthesis".to_owned(),
            }),
            Some(character) => Ok(Expr::Set(CharSet::new(vec![(
                character as u32,
                character as u32,
            )]))),
            None => Err(self.error("expected an expression")),
        }
    }

    fn character_class(&mut self, opening_offset: usize) -> Result<CharSet, ParseError> {
        let negated = if self.peek() == Some('^') {
            self.take();
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut found_character = false;
        while let Some(character) = self.peek() {
            if character == ']' {
                self.take();
                if !found_character {
                    return Err(ParseError {
                        byte_offset: opening_offset,
                        message: "character classes must contain at least one character".to_owned(),
                    });
                }
                return Ok(if negated {
                    CharSet::complement(ranges)
                } else {
                    CharSet::new(ranges)
                });
            }

            let (start, can_start_range) = if character == '\\' {
                self.take();
                (self.escape()?, false)
            } else {
                let character = self.take().expect("peeked character");
                (character as u32, character != '-')
            };
            found_character = true;

            if can_start_range && self.peek() == Some('-') && self.peek_next() != Some(']') {
                let hyphen_offset = self.offset();
                self.take();
                let end = match self.take() {
                    Some('\\') => self.escape()?,
                    Some(']') | None => {
                        return Err(ParseError {
                            byte_offset: hyphen_offset,
                            message: "character range is missing its endpoint".to_owned(),
                        })
                    }
                    Some(character) => character as u32,
                };
                if end < start {
                    return Err(ParseError {
                        byte_offset: hyphen_offset,
                        message: "character range endpoint precedes its start".to_owned(),
                    });
                }
                ranges.push((start, end));
            } else {
                ranges.push((start, start));
            }
        }
        Err(ParseError {
            byte_offset: opening_offset,
            message: "unclosed character class".to_owned(),
        })
    }

    fn escape(&mut self) -> Result<u32, ParseError> {
        let escape_offset = self.offset();
        let escaped = self.take().ok_or_else(|| ParseError {
            byte_offset: escape_offset,
            message: "trailing backslash".to_owned(),
        })?;
        match escaped {
            'n' => Ok('\n' as u32),
            'r' => Ok('\r' as u32),
            't' => Ok('\t' as u32),
            '0' => Ok(0),
            'x' => {
                let first = self.take().and_then(|character| character.to_digit(16));
                let second = self.take().and_then(|character| character.to_digit(16));
                match (first, second) {
                    (Some(first), Some(second)) => Ok(first * 16 + second),
                    _ => Err(ParseError {
                        byte_offset: escape_offset,
                        message: "\\x escape requires exactly two hexadecimal digits".to_owned(),
                    }),
                }
            }
            character if character.is_ascii_alphanumeric() => Err(ParseError {
                byte_offset: escape_offset,
                message: "unsupported alphanumeric escape".to_owned(),
            }),
            character => Ok(character as u32),
        }
    }
}

pub(crate) fn parse(source: &str) -> Result<Expr, ParseError> {
    Parser::new(source).parse()
}

#[cfg(test)]
mod tests {
    use super::{parse, Expr};

    #[test]
    fn leading_and_trailing_class_hyphens_are_literals() {
        for pattern in ["[-a]", "[a-]"] {
            let Expr::Set(character_set) = parse(pattern).expect("class parses") else {
                panic!("class is one character set");
            };
            assert_eq!(character_set.ranges, [(45, 45), (97, 97)]);
        }
    }
}
