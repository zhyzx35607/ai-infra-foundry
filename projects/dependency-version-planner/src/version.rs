use std::{cmp::Ordering, fmt, str::FromStr};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<Identifier>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Identifier {
    Numeric(u64),
    Text(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ParseError {}

impl FromStr for Version {
    type Err = ParseError;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let input = input.strip_prefix('v').unwrap_or(input);
        let (core, pre) = input
            .split_once('-')
            .map_or((input, None), |(a, b)| (a, Some(b)));
        let parts: Vec<_> = core.split('.').collect();
        if parts.len() != 3 {
            return Err(ParseError(format!(
                "version must have major.minor.patch: {input}"
            )));
        }
        fn number(s: &str) -> Result<u64, ParseError> {
            if s.is_empty()
                || (s.len() > 1 && s.starts_with('0'))
                || !s.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ParseError(format!(
                    "invalid numeric version component: {s}"
                )));
            }
            s.parse()
                .map_err(|_| ParseError(format!("version component out of range: {s}")))
        }
        let prerelease = if let Some(p) = pre {
            if p.is_empty() {
                return Err(ParseError("empty prerelease".into()));
            }
            p.split('.')
                .map(|s| {
                    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                        return Err(ParseError(format!("invalid prerelease identifier: {s}")));
                    }
                    if s.bytes().all(|b| b.is_ascii_digit()) {
                        if s.len() > 1 && s.starts_with('0') {
                            return Err(ParseError(format!(
                                "leading zero in prerelease identifier: {s}"
                            )));
                        }
                        s.parse()
                            .map(Identifier::Numeric)
                            .map_err(|_| ParseError(format!("prerelease number out of range: {s}")))
                    } else {
                        Ok(Identifier::Text(s.to_owned()))
                    }
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        Ok(Self {
            major: number(parts[0])?,
            minor: number(parts[1])?,
            patch: number(parts[2])?,
            prerelease,
        })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => {
                        for (a, b) in self.prerelease.iter().zip(&other.prerelease) {
                            let c = match (a, b) {
                                (Identifier::Numeric(x), Identifier::Numeric(y)) => x.cmp(y),
                                (Identifier::Numeric(_), Identifier::Text(_)) => Ordering::Less,
                                (Identifier::Text(_), Identifier::Numeric(_)) => Ordering::Greater,
                                (Identifier::Text(x), Identifier::Text(y)) => x.cmp(y),
                            };
                            if c != Ordering::Equal {
                                return c;
                            }
                        }
                        self.prerelease.len().cmp(&other.prerelease.len())
                    }
                },
            )
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            f.write_str("-")?;
            for (i, id) in self.prerelease.iter().enumerate() {
                if i > 0 {
                    f.write_str(".")?;
                }
                match id {
                    Identifier::Numeric(n) => write!(f, "{n}")?,
                    Identifier::Text(s) => f.write_str(s)?,
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comparator {
    pub op: Op,
    pub version: Version,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Constraint {
    pub comparators: Vec<Comparator>,
}

impl Constraint {
    pub fn any() -> Self {
        Self::default()
    }
    pub fn matches(&self, version: &Version) -> bool {
        self.comparators.iter().all(|c| match c.op {
            Op::Eq => version == &c.version,
            Op::Gt => version > &c.version,
            Op::Ge => version >= &c.version,
            Op::Lt => version < &c.version,
            Op::Le => version <= &c.version,
        })
    }
}
impl FromStr for Constraint {
    type Err = ParseError;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let input = input.trim();
        if input.is_empty() || input == "*" {
            return Ok(Self::any());
        }
        let mut comparators = Vec::new();
        for token in input
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
        {
            let (op, rest) = if let Some(s) = token.strip_prefix(">=") {
                (Op::Ge, s)
            } else if let Some(s) = token.strip_prefix("<=") {
                (Op::Le, s)
            } else if let Some(s) = token.strip_prefix('>') {
                (Op::Gt, s)
            } else if let Some(s) = token.strip_prefix('<') {
                (Op::Lt, s)
            } else if let Some(s) = token.strip_prefix('=') {
                (Op::Eq, s)
            } else {
                (Op::Eq, token)
            };
            comparators.push(Comparator {
                op,
                version: rest.parse()?,
            });
        }
        if comparators.is_empty() {
            return Err(ParseError("empty constraint".into()));
        }
        Ok(Self { comparators })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prerelease_order_and_constraint_bounds() {
        let parse = |s: &str| s.parse::<Version>().unwrap();
        assert!(parse("1.2.3-alpha.2") < parse("1.2.3-alpha.10"));
        assert!(parse("1.2.3-rc.1") < parse("1.2.3"));
        let c: Constraint = ">=1.0.0, <2.0.0".parse().unwrap();
        assert!(c.matches(&parse("1.9.9")));
        assert!(!c.matches(&parse("2.0.0")));
        assert!("=1.2.3"
            .parse::<Constraint>()
            .unwrap()
            .matches(&parse("1.2.3")));
    }
}
