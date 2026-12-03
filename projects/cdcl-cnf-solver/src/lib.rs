//! A compact, bounded DIMACS SAT solver with a checkable RUP proof trace.

mod parser;
mod solver;

pub mod checker;
pub mod oracle;

pub use parser::{parse_dimacs, ParseError};
pub use solver::{solve, SolveLimits, SolveResult};

/// A CNF formula using DIMACS signed integer literals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formula {
    pub num_vars: usize,
    pub clauses: Vec<Vec<i32>>,
}
