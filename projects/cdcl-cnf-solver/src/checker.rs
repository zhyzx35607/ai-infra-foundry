use crate::Formula;

/// Checks that `model` satisfies every clause in `formula`.
///
/// Models may be zero-based (`model[var - 1]`) or 1-based with an unused
/// element at index zero (`model[var]`). The latter is used by the solver.
pub fn check_model(formula: &Formula, model: &[bool]) -> bool {
    if model.len() != formula.num_vars && model.len() != formula.num_vars.saturating_add(1) {
        return false;
    }
    if !formula_is_well_formed(formula) {
        return false;
    }

    formula.clauses.iter().all(|clause| {
        clause.iter().any(|&literal| {
            let Some((variable, positive)) = decode_literal(literal, formula.num_vars) else {
                return false;
            };
            let value = if model.len() == formula.num_vars {
                model[variable - 1]
            } else {
                model[variable]
            };
            value == positive
        })
    })
}

/// Independently checks a deletion-free RUP trace ending in the empty clause.
///
/// Each candidate clause is checked against the original formula and all
/// preceding additions by negating its literals and performing naive unit
/// propagation from scratch.
pub fn check_proof(formula: &Formula, proof: &[Vec<i32>]) -> bool {
    if !formula_is_well_formed(formula)
        || proof.is_empty()
        || !proof.last().is_some_and(Vec::is_empty)
    {
        return false;
    }

    let mut database = formula.clauses.clone();
    for clause in proof {
        if !clause
            .iter()
            .all(|&literal| decode_literal(literal, formula.num_vars).is_some())
        {
            return false;
        }
        if !is_rup(&database, clause, formula.num_vars) {
            return false;
        }
        database.push(clause.clone());
    }
    true
}

fn formula_is_well_formed(formula: &Formula) -> bool {
    formula
        .clauses
        .iter()
        .flatten()
        .all(|&literal| decode_literal(literal, formula.num_vars).is_some())
}

fn decode_literal(literal: i32, num_vars: usize) -> Option<(usize, bool)> {
    if literal == 0 {
        return None;
    }
    let variable = literal.unsigned_abs() as usize;
    (variable <= num_vars).then_some((variable, literal > 0))
}

fn is_rup(database: &[Vec<i32>], clause: &[i32], num_vars: usize) -> bool {
    let mut assignment = vec![0_i8; num_vars.saturating_add(1)];

    for &literal in clause {
        let Some((variable, positive)) = decode_literal(literal, num_vars) else {
            return false;
        };
        let assumed_value = if positive { -1 } else { 1 };
        if !assign(&mut assignment, variable, assumed_value) {
            return true;
        }
    }

    loop {
        let mut changed = false;
        for current_clause in database {
            let mut unassigned_literal = None;
            let mut unassigned_count = 0;
            let mut seen_unassigned = Vec::new();
            let mut satisfied = false;

            for &literal in current_clause {
                let Some((variable, positive)) = decode_literal(literal, num_vars) else {
                    return false;
                };
                match assignment[variable] {
                    0 => {
                        if seen_unassigned
                            .iter()
                            .any(|&(seen_variable, seen_positive)| {
                                seen_variable == variable && seen_positive != positive
                            })
                        {
                            satisfied = true;
                            break;
                        }
                        if !seen_unassigned.contains(&(variable, positive)) {
                            seen_unassigned.push((variable, positive));
                            unassigned_count += 1;
                            unassigned_literal = Some((variable, positive));
                        }
                    }
                    value if (value > 0) == positive => {
                        satisfied = true;
                        break;
                    }
                    _ => {}
                }
            }

            if satisfied {
                continue;
            }
            match unassigned_count {
                0 => return true,
                1 => {
                    let (variable, positive) = unassigned_literal.expect("one literal counted");
                    let value = if positive { 1 } else { -1 };
                    if !assign(&mut assignment, variable, value) {
                        return true;
                    }
                    changed = true;
                }
                _ => {}
            }
        }
        if !changed {
            return false;
        }
    }
}

fn assign(assignment: &mut [i8], variable: usize, value: i8) -> bool {
    match assignment[variable] {
        0 => {
            assignment[variable] = value;
            true
        }
        existing => existing == value,
    }
}

#[cfg(test)]
mod tests {
    use super::{check_model, check_proof};
    use crate::Formula;

    #[test]
    fn checks_models_and_unit_propagation_proofs() {
        let sat = Formula {
            num_vars: 2,
            clauses: vec![vec![1, 2], vec![-1, 2]],
        };
        assert!(check_model(&sat, &[false, true, true]));
        assert!(!check_model(&sat, &[false, true, false]));

        let unsat = Formula {
            num_vars: 1,
            clauses: vec![vec![1], vec![-1]],
        };
        assert!(check_proof(&unsat, &[vec![]]));
        assert!(!check_proof(&sat, &[vec![]]));
    }

    #[test]
    fn rup_chain_may_use_previous_additions() {
        let formula = Formula {
            num_vars: 2,
            clauses: vec![vec![1, 2], vec![1, -2], vec![-1, 2], vec![-1, -2]],
        };
        // The first resolvent is RUP. Adding it propagates 1, which then
        // makes the empty clause RUP after the remaining three clauses.
        assert!(check_proof(&formula, &[vec![1], vec![-1], vec![]]));
    }
}
