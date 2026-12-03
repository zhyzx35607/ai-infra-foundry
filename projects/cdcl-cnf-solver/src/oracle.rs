use crate::Formula;

/// Maximum size handled by [`exhaustive_model`] to keep accidental calls
/// bounded. Verification workloads can pass a tighter explicit bound.
pub const DEFAULT_MAX_EXHAUSTIVE_VARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OracleError {
    TooManyVariables { variables: usize, maximum: usize },
    InvalidLiteral(i32),
}

/// Exhaustively finds a satisfying assignment for a small formula.
///
/// The returned model is 1-based, with index zero unused, matching the solver
/// representation. `None` means either the bounded search found the formula
/// unsatisfiable or the formula exceeded the default oracle bound. Call
/// [`exhaustive_model_with_limit`] when those outcomes need to be distinguished.
pub fn exhaustive_model(formula: &Formula) -> Option<Vec<bool>> {
    exhaustive_model_with_limit(formula, DEFAULT_MAX_EXHAUSTIVE_VARS)
        .ok()
        .flatten()
}

/// Exhaustively solves `formula`, distinguishing an unsatisfiable formula from
/// one outside the requested variable bound.
pub fn exhaustive_model_with_limit(
    formula: &Formula,
    max_vars: usize,
) -> Result<Option<Vec<bool>>, OracleError> {
    if formula.num_vars > max_vars || formula.num_vars >= usize::BITS as usize {
        return Err(OracleError::TooManyVariables {
            variables: formula.num_vars,
            maximum: max_vars.min((usize::BITS as usize).saturating_sub(1)),
        });
    }
    for &literal in formula.clauses.iter().flatten() {
        let variable = literal.unsigned_abs() as usize;
        if literal == 0 || variable > formula.num_vars {
            return Err(OracleError::InvalidLiteral(literal));
        }
    }

    let assignment_count = 1_usize << formula.num_vars;
    for bits in 0..assignment_count {
        let mut model = vec![false; formula.num_vars.saturating_add(1)];
        for (variable, value) in model.iter_mut().enumerate().skip(1) {
            *value = (bits & (1 << (variable - 1))) != 0;
        }
        if formula.clauses.iter().all(|clause| {
            clause.iter().any(|&literal| {
                let variable = literal.unsigned_abs() as usize;
                model[variable] == (literal > 0)
            })
        }) {
            return Ok(Some(model));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{exhaustive_model_with_limit, OracleError};
    use crate::Formula;

    #[test]
    fn exhaustive_oracle_finds_sat_and_unsat_formulas() {
        let sat = Formula {
            num_vars: 2,
            clauses: vec![vec![1, 2], vec![-1, 2]],
        };
        let model = exhaustive_model_with_limit(&sat, 2).unwrap().unwrap();
        assert_eq!(model.len(), 3);
        assert!(model[2]);

        let unsat = Formula {
            num_vars: 1,
            clauses: vec![vec![1], vec![-1]],
        };
        assert_eq!(exhaustive_model_with_limit(&unsat, 1).unwrap(), None);
    }

    #[test]
    fn oracle_reports_its_bound_and_invalid_literals() {
        let too_large = Formula {
            num_vars: 3,
            clauses: Vec::new(),
        };
        assert!(matches!(
            exhaustive_model_with_limit(&too_large, 2),
            Err(OracleError::TooManyVariables { .. })
        ));

        let invalid = Formula {
            num_vars: 1,
            clauses: vec![vec![2]],
        };
        assert_eq!(
            exhaustive_model_with_limit(&invalid, 1),
            Err(OracleError::InvalidLiteral(2))
        );
    }
}
