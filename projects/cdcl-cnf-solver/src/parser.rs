use crate::Formula;
use std::error::Error;
use std::fmt::{Display, Formatter};

/// A failure encountered while parsing bounded DIMACS CNF input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    MissingHeader,
    DuplicateHeader,
    InvalidHeader,
    InvalidInteger(String),
    VariableLimit { requested: usize, limit: usize },
    ClauseLimit { requested: usize, limit: usize },
    LiteralLimit { requested: usize, limit: usize },
    LiteralOutOfRange { literal: i32, variables: usize },
    TooManyClauses { declared: usize },
    ClauseCountMismatch { declared: usize, parsed: usize },
    UnterminatedClause,
    IntegerOverflow,
}

impl Display for ParseError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHeader => write!(formatter, "missing DIMACS p cnf header"),
            Self::DuplicateHeader => write!(formatter, "duplicate DIMACS header"),
            Self::InvalidHeader => write!(formatter, "invalid DIMACS p cnf header"),
            Self::InvalidInteger(value) => write!(formatter, "invalid DIMACS integer {value:?}"),
            Self::VariableLimit { requested, limit } => {
                write!(
                    formatter,
                    "variable count {requested} exceeds limit {limit}"
                )
            }
            Self::ClauseLimit { requested, limit } => {
                write!(formatter, "clause count {requested} exceeds limit {limit}")
            }
            Self::LiteralLimit { requested, limit } => {
                write!(formatter, "literal count {requested} exceeds limit {limit}")
            }
            Self::LiteralOutOfRange { literal, variables } => {
                write!(
                    formatter,
                    "literal {literal} exceeds declared variable count {variables}"
                )
            }
            Self::TooManyClauses { declared } => {
                write!(formatter, "input contains more than {declared} clauses")
            }
            Self::ClauseCountMismatch { declared, parsed } => write!(
                formatter,
                "header declares {declared} clauses but input contains {parsed}"
            ),
            Self::UnterminatedClause => write!(formatter, "input ends before a clause terminator"),
            Self::IntegerOverflow => {
                write!(formatter, "DIMACS integer is outside the supported range")
            }
        }
    }
}

impl Error for ParseError {}

/// Parse DIMACS CNF while enforcing explicit bounds before retaining input clauses.
///
/// Comments are accepted on lines whose first non-whitespace character is `c`.
/// Clauses may span lines. Duplicate literals are removed and tautological clauses
/// are omitted, while an empty clause remains in the resulting formula.
pub fn parse_dimacs(
    input: &str,
    max_vars: usize,
    max_clauses: usize,
    max_literals: usize,
) -> Result<Formula, ParseError> {
    let mut header: Option<(usize, usize)> = None;
    let mut clauses = Vec::new();
    let mut pending = Vec::new();
    let mut parsed_count = 0usize;
    let mut literal_count = 0usize;

    for line in input.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('c') {
            continue;
        }

        let mut fields = trimmed.split_whitespace();
        let first = fields.next().expect("non-empty line has a field");
        if first == "p" {
            if header.is_some() {
                return Err(ParseError::DuplicateHeader);
            }
            let (Some(format), Some(vars), Some(clause_count), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(ParseError::InvalidHeader);
            };
            if format != "cnf" {
                return Err(ParseError::InvalidHeader);
            }
            let vars = parse_usize(vars)?;
            let clause_count = parse_usize(clause_count)?;
            if vars > max_vars {
                return Err(ParseError::VariableLimit {
                    requested: vars,
                    limit: max_vars,
                });
            }
            if clause_count > max_clauses {
                return Err(ParseError::ClauseLimit {
                    requested: clause_count,
                    limit: max_clauses,
                });
            }
            header = Some((vars, clause_count));
            continue;
        }

        let Some((num_vars, declared_clauses)) = header else {
            return Err(ParseError::MissingHeader);
        };
        for token in std::iter::once(first).chain(fields) {
            let literal = token
                .parse::<i32>()
                .map_err(|_| ParseError::InvalidInteger(token.to_owned()))?;
            if literal == 0 {
                parsed_count = parsed_count
                    .checked_add(1)
                    .ok_or(ParseError::IntegerOverflow)?;
                if parsed_count > declared_clauses {
                    return Err(ParseError::TooManyClauses {
                        declared: declared_clauses,
                    });
                }
                let normalized = normalize_clause(&pending);
                if let Some(clause) = normalized {
                    clauses.push(clause);
                }
                pending.clear();
                continue;
            }
            let variable = literal.checked_abs().ok_or(ParseError::IntegerOverflow)? as usize;
            if variable > num_vars {
                return Err(ParseError::LiteralOutOfRange {
                    literal,
                    variables: num_vars,
                });
            }
            literal_count = literal_count
                .checked_add(1)
                .ok_or(ParseError::IntegerOverflow)?;
            if literal_count > max_literals {
                return Err(ParseError::LiteralLimit {
                    requested: literal_count,
                    limit: max_literals,
                });
            }
            pending.push(literal);
        }
    }

    let Some((num_vars, declared_clauses)) = header else {
        return Err(ParseError::MissingHeader);
    };
    if !pending.is_empty() {
        return Err(ParseError::UnterminatedClause);
    }
    if parsed_count != declared_clauses {
        return Err(ParseError::ClauseCountMismatch {
            declared: declared_clauses,
            parsed: parsed_count,
        });
    }
    Ok(Formula { num_vars, clauses })
}

fn parse_usize(value: &str) -> Result<usize, ParseError> {
    value
        .parse::<usize>()
        .map_err(|_| ParseError::InvalidInteger(value.to_owned()))
}

/// Return a sorted duplicate-free clause, or `None` for a tautology.
pub(crate) fn normalize_clause(clause: &[i32]) -> Option<Vec<i32>> {
    let mut literals = clause.to_vec();
    literals.sort_unstable();
    literals.dedup();
    if literals
        .iter()
        .any(|literal| literals.binary_search(&-*literal).is_ok())
    {
        return None;
    }
    Some(literals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_normalizes_clauses_and_keeps_empty_clause() {
        let parsed =
            parse_dimacs("c sample\np cnf 3 4\n1 1 -2 0\n2 -2 0\n0\n3 0\n", 3, 4, 8).unwrap();
        assert_eq!(parsed.clauses, vec![vec![-2, 1], vec![], vec![3]]);
    }

    #[test]
    fn parser_rejects_bounds_and_unterminated_clauses() {
        assert!(matches!(
            parse_dimacs("p cnf 4 0\n", 3, 2, 4),
            Err(ParseError::VariableLimit { .. })
        ));
        assert_eq!(
            parse_dimacs("p cnf 1 1\n1", 1, 1, 1),
            Err(ParseError::UnterminatedClause)
        );
    }
}
