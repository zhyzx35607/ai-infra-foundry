use crate::parser::normalize_clause;
use crate::Formula;

/// Search limits. A discovered conflict beyond the configured budget returns `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolveLimits {
    pub max_decisions: usize,
    pub max_conflicts: usize,
}

/// Result of bounded CDCL search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SolveResult {
    /// A 1-based assignment. Index zero is unused and every formula variable is assigned.
    Sat(Vec<bool>),
    /// Deletion-free RUP additions, with the empty clause as the final addition.
    Unsat { proof: Vec<Vec<i32>> },
    /// A decision or conflict budget prevented a conclusion.
    Unknown,
}

#[derive(Clone, Debug)]
struct Clause {
    literals: Vec<i32>,
    watch_a: usize,
    watch_b: usize,
}

struct Engine {
    num_vars: usize,
    clauses: Vec<Clause>,
    watches: Vec<Vec<usize>>,
    assignment: Vec<i8>,
    level: Vec<usize>,
    reason: Vec<Option<usize>>,
    trail: Vec<i32>,
    trail_limits: Vec<usize>,
    queue_head: usize,
    activity: Vec<f64>,
    activity_increment: f64,
    proof: Vec<Vec<i32>>,
}

/// Solve a formula using watched-literal propagation and first-UIP CDCL.
pub fn solve(formula: &Formula, limits: SolveLimits) -> SolveResult {
    let Some(watch_count) = formula.num_vars.checked_mul(2) else {
        return SolveResult::Unknown;
    };
    let Some(assignment_count) = formula.num_vars.checked_add(1) else {
        return SolveResult::Unknown;
    };

    let mut engine = Engine {
        num_vars: formula.num_vars,
        clauses: Vec::new(),
        watches: vec![Vec::new(); watch_count],
        assignment: vec![0; assignment_count],
        level: vec![0; assignment_count],
        reason: vec![None; assignment_count],
        trail: Vec::new(),
        trail_limits: Vec::new(),
        queue_head: 0,
        activity: vec![0.0; assignment_count],
        activity_increment: 1.0,
        proof: Vec::new(),
    };

    for source_clause in &formula.clauses {
        if source_clause.iter().any(|literal| {
            *literal == 0
                || literal
                    .checked_abs()
                    .is_none_or(|variable| variable as usize > formula.num_vars)
        }) {
            return SolveResult::Unknown;
        }
        let Some(literals) = normalize_clause(source_clause) else {
            continue;
        };
        if literals.is_empty() {
            if limits.max_conflicts == 0 {
                return SolveResult::Unknown;
            }
            return SolveResult::Unsat {
                proof: vec![Vec::new()],
            };
        }
        engine.add_clause(literals);
    }

    let mut initial_conflict = None;
    for clause_id in 0..engine.clauses.len() {
        if engine.clauses[clause_id].literals.len() == 1 {
            let unit = engine.clauses[clause_id].literals[0];
            if !engine.enqueue(unit, Some(clause_id)) {
                initial_conflict = Some(clause_id);
                break;
            }
        }
    }

    let mut decisions = 0usize;
    let mut conflicts = 0usize;
    loop {
        let conflict = initial_conflict.take().or_else(|| engine.propagate());
        if let Some(conflict_id) = conflict {
            conflicts = conflicts.saturating_add(1);
            if conflicts > limits.max_conflicts {
                return SolveResult::Unknown;
            }
            if engine.decision_level() == 0 {
                engine.proof.push(Vec::new());
                return SolveResult::Unsat {
                    proof: engine.proof,
                };
            }

            let (learned, backtrack_level) = engine.analyze(conflict_id);
            engine.proof.push(learned.clone());
            if learned.is_empty() {
                return SolveResult::Unsat {
                    proof: engine.proof,
                };
            }
            let learned_id = engine.add_clause(learned.clone());
            engine.backtrack(backtrack_level);
            if !engine.enqueue(learned[0], Some(learned_id)) {
                // A first-UIP clause is asserting after its computed backjump.
                return SolveResult::Unknown;
            }
            continue;
        }

        let Some(variable) = engine.choose_variable() else {
            let mut model = vec![false; assignment_count];
            for variable in 1..=engine.num_vars {
                model[variable] = engine.assignment[variable] > 0;
            }
            return SolveResult::Sat(model);
        };
        if decisions >= limits.max_decisions {
            return SolveResult::Unknown;
        }
        decisions += 1;
        engine.trail_limits.push(engine.trail.len());
        let decision = variable as i32;
        if !engine.enqueue(decision, None) {
            return SolveResult::Unknown;
        }
    }
}

impl Engine {
    fn add_clause(&mut self, literals: Vec<i32>) -> usize {
        let clause_id = self.clauses.len();
        let second_watch = usize::from(literals.len() > 1);
        let first_literal = literals[0];
        self.clauses.push(Clause {
            literals,
            watch_a: 0,
            watch_b: second_watch,
        });
        if second_watch != 0 {
            let second_literal = self.clauses[clause_id].literals[second_watch];
            self.watches[literal_index(first_literal)].push(clause_id);
            self.watches[literal_index(second_literal)].push(clause_id);
        }
        clause_id
    }

    fn decision_level(&self) -> usize {
        self.trail_limits.len()
    }

    fn literal_value(&self, literal: i32) -> i8 {
        let value = self.assignment[literal.unsigned_abs() as usize];
        if literal > 0 {
            value
        } else {
            -value
        }
    }

    fn enqueue(&mut self, literal: i32, reason: Option<usize>) -> bool {
        let variable = literal.unsigned_abs() as usize;
        let desired = if literal > 0 { 1 } else { -1 };
        match self.assignment[variable] {
            current if current == desired => true,
            0 => {
                self.assignment[variable] = desired;
                self.level[variable] = self.decision_level();
                self.reason[variable] = reason;
                self.trail.push(literal);
                true
            }
            _ => false,
        }
    }

    fn propagate(&mut self) -> Option<usize> {
        while self.queue_head < self.trail.len() {
            let assigned = self.trail[self.queue_head];
            self.queue_head += 1;
            let false_literal = -assigned;
            let watch_index = literal_index(false_literal);
            let pending = std::mem::take(&mut self.watches[watch_index]);
            let mut retained = Vec::with_capacity(pending.len());

            for (position, clause_id) in pending.iter().copied().enumerate() {
                let (false_watch, other_watch) = {
                    let clause = &self.clauses[clause_id];
                    if clause.literals[clause.watch_a] == false_literal {
                        (clause.watch_a, clause.watch_b)
                    } else if clause.literals[clause.watch_b] == false_literal {
                        (clause.watch_b, clause.watch_a)
                    } else {
                        // Defensive retention in case a stale watch is encountered.
                        retained.push(clause_id);
                        continue;
                    }
                };
                let other_literal = self.clauses[clause_id].literals[other_watch];
                if self.literal_value(other_literal) > 0 {
                    retained.push(clause_id);
                    continue;
                }

                let replacement = {
                    let clause = &self.clauses[clause_id];
                    (0..clause.literals.len()).find(|candidate| {
                        *candidate != false_watch
                            && *candidate != other_watch
                            && self.literal_value(clause.literals[*candidate]) >= 0
                    })
                };
                if let Some(replacement_watch) = replacement {
                    let replacement_literal = self.clauses[clause_id].literals[replacement_watch];
                    let clause = &mut self.clauses[clause_id];
                    if clause.watch_a == false_watch {
                        clause.watch_a = replacement_watch;
                    } else {
                        clause.watch_b = replacement_watch;
                    }
                    self.watches[literal_index(replacement_literal)].push(clause_id);
                    continue;
                }

                retained.push(clause_id);
                if self.literal_value(other_literal) < 0
                    || !self.enqueue(other_literal, Some(clause_id))
                {
                    retained.extend_from_slice(&pending[position + 1..]);
                    self.watches[watch_index] = retained;
                    return Some(clause_id);
                }
            }
            self.watches[watch_index] = retained;
        }
        None
    }

    fn analyze(&mut self, conflict_id: usize) -> (Vec<i32>, usize) {
        let current_level = self.decision_level();
        let mut learned = vec![0];
        let mut seen = vec![false; self.num_vars + 1];
        let mut current_path = 0usize;
        let mut trail_position = self.trail.len();
        let mut clause_id = conflict_id;
        let mut pivot = 0i32;

        loop {
            let clause_literals = self.clauses[clause_id].literals.clone();
            for literal in clause_literals {
                let variable = literal.unsigned_abs() as usize;
                if (pivot != 0 && variable == pivot.unsigned_abs() as usize)
                    || seen[variable]
                    || self.level[variable] == 0
                {
                    continue;
                }
                seen[variable] = true;
                self.activity[variable] += self.activity_increment;
                if self.level[variable] == current_level {
                    current_path += 1;
                } else {
                    learned.push(literal);
                }
            }

            let asserting = loop {
                trail_position -= 1;
                let literal = self.trail[trail_position];
                if seen[literal.unsigned_abs() as usize] {
                    break literal;
                }
            };
            let asserting_variable = asserting.unsigned_abs() as usize;
            seen[asserting_variable] = false;
            current_path -= 1;
            if current_path == 0 {
                learned[0] = -asserting;
                break;
            }
            pivot = asserting;
            clause_id = self.reason[asserting_variable]
                .expect("a non-UIP current-level implication has a reason");
        }

        self.activity_increment /= 0.95;
        if self.activity_increment > 1.0e100 {
            for activity in &mut self.activity {
                *activity *= 1.0e-100;
            }
            self.activity_increment *= 1.0e-100;
        }

        let backtrack_level = learned[1..]
            .iter()
            .map(|literal| self.level[literal.unsigned_abs() as usize])
            .max()
            .unwrap_or(0);
        (learned, backtrack_level)
    }

    fn backtrack(&mut self, target_level: usize) {
        if target_level >= self.decision_level() {
            return;
        }
        let cut = self.trail_limits[target_level];
        for literal in self.trail[cut..].iter().rev().copied() {
            let variable = literal.unsigned_abs() as usize;
            self.assignment[variable] = 0;
            self.level[variable] = 0;
            self.reason[variable] = None;
        }
        self.trail.truncate(cut);
        self.trail_limits.truncate(target_level);
        self.queue_head = self.queue_head.min(cut);
    }

    fn choose_variable(&self) -> Option<usize> {
        let mut best_variable = None;
        let mut best_activity = f64::NEG_INFINITY;
        for variable in 1..=self.num_vars {
            if self.assignment[variable] == 0 && self.activity[variable] > best_activity {
                best_variable = Some(variable);
                best_activity = self.activity[variable];
            }
        }
        best_variable
    }
}

fn literal_index(literal: i32) -> usize {
    let variable_index = literal.unsigned_abs() as usize - 1;
    variable_index * 2 + usize::from(literal < 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> SolveLimits {
        SolveLimits {
            max_decisions: 100,
            max_conflicts: 100,
        }
    }

    #[test]
    fn cdcl_finds_sat_models_and_certifies_unsat() {
        let sat = Formula {
            num_vars: 3,
            clauses: vec![vec![1, 2], vec![-1, 3], vec![-2, 3]],
        };
        let SolveResult::Sat(model) = solve(&sat, limits()) else {
            panic!("expected SAT");
        };
        assert_eq!(model.len(), 4);
        assert!(sat.clauses.iter().all(|clause| {
            clause.iter().any(|literal| {
                let value = model[literal.unsigned_abs() as usize];
                if *literal > 0 {
                    value
                } else {
                    !value
                }
            })
        }));

        let unsat = Formula {
            num_vars: 2,
            clauses: vec![vec![1, 2], vec![-1, 2], vec![1, -2], vec![-1, -2]],
        };
        let SolveResult::Unsat { proof } = solve(&unsat, limits()) else {
            panic!("expected UNSAT");
        };
        assert_eq!(proof.last(), Some(&Vec::new()));
        assert!(!proof.is_empty());
    }

    #[test]
    fn exhausted_budgets_return_unknown() {
        let formula = Formula {
            num_vars: 2,
            clauses: vec![vec![1, 2], vec![-1, 2], vec![1, -2], vec![-1, -2]],
        };
        assert_eq!(
            solve(
                &formula,
                SolveLimits {
                    max_decisions: 0,
                    max_conflicts: 0,
                }
            ),
            SolveResult::Unknown
        );

        assert_eq!(
            solve(
                &Formula {
                    num_vars: 0,
                    clauses: vec![vec![]],
                },
                SolveLimits {
                    max_decisions: 10,
                    max_conflicts: 0,
                }
            ),
            SolveResult::Unknown
        );
    }
}
