use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{Atom, Program, Rule, Term};

pub type Relations = BTreeMap<String, BTreeSet<Vec<String>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NaiveEvaluation {
    pub relations: Relations,
    /// Number of complete body substitutions considered across all rule passes.
    pub rule_work: u64,
}

/// Evaluates a program by repeatedly applying every rule to the full relations.
///
/// This deliberately simple implementation is intended as a reference for the
/// semi-naive evaluator, so it does not use relation indexes or deltas.
pub fn evaluate_naive(program: &Program) -> Relations {
    evaluate_naive_with_work(program).relations
}

pub fn evaluate_naive_with_work(program: &Program) -> NaiveEvaluation {
    let mut relations = Relations::new();

    for fact in &program.facts {
        if let Some(tuple) = fact_tuple(fact) {
            relations
                .entry(fact.predicate.clone())
                .or_default()
                .insert(tuple);
        }
    }

    let mut rule_work = 0_u64;
    loop {
        let mut additions = Relations::new();

        for rule in &program.rules {
            let substitutions = evaluate_body(rule, &relations);
            rule_work = rule_work.saturating_add(substitutions.len() as u64);

            for substitution in substitutions {
                if let Some(tuple) = instantiate(&rule.head, &substitution) {
                    additions
                        .entry(rule.head.predicate.clone())
                        .or_default()
                        .insert(tuple);
                }
            }
        }

        let mut changed = false;
        for (predicate, tuples) in additions {
            let relation = relations.entry(predicate).or_default();
            let old_len = relation.len();
            relation.extend(tuples);
            changed |= relation.len() != old_len;
        }

        if !changed {
            break;
        }
    }

    NaiveEvaluation {
        relations,
        rule_work,
    }
}

type Substitution = BTreeMap<String, String>;

fn evaluate_body(rule: &Rule, relations: &Relations) -> Vec<Substitution> {
    let mut substitutions = vec![Substitution::new()];

    for atom in &rule.body {
        let Some(tuples) = relations.get(&atom.predicate) else {
            return Vec::new();
        };

        let mut next = Vec::new();
        for substitution in &substitutions {
            for tuple in tuples {
                if let Some(extended) = unify(atom, tuple, substitution) {
                    next.push(extended);
                }
            }
        }
        substitutions = next;
        if substitutions.is_empty() {
            return substitutions;
        }
    }

    substitutions
}

fn unify(atom: &Atom, tuple: &[String], substitution: &Substitution) -> Option<Substitution> {
    if atom.terms.len() != tuple.len() {
        return None;
    }

    let mut extended = substitution.clone();
    for (term, value) in atom.terms.iter().zip(tuple) {
        match term {
            Term::Constant(constant) if constant != value => return None,
            Term::Constant(_) => {}
            Term::Variable(variable) => match extended.get(variable) {
                Some(existing) if existing != value => return None,
                Some(_) => {}
                None => {
                    extended.insert(variable.clone(), value.clone());
                }
            },
        }
    }

    Some(extended)
}

fn instantiate(atom: &Atom, substitution: &Substitution) -> Option<Vec<String>> {
    atom.terms
        .iter()
        .map(|term| match term {
            Term::Constant(value) => Some(value.clone()),
            Term::Variable(variable) => substitution.get(variable).cloned(),
        })
        .collect()
}

fn fact_tuple(fact: &Atom) -> Option<Vec<String>> {
    fact.terms
        .iter()
        .map(|term| match term {
            Term::Constant(value) => Some(value.clone()),
            Term::Variable(_) => None,
        })
        .collect()
}
