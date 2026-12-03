use cdcl_cnf_solver::{parse_dimacs, solve, Formula, SolveLimits, SolveResult};
use std::fs;
use std::io::{self, Read};

const DEFAULT_MAX_VARS: usize = 100_000;
const DEFAULT_MAX_CLAUSES: usize = 1_000_000;
const DEFAULT_MAX_LITERALS: usize = 5_000_000;
const DEFAULT_MAX_DECISIONS: usize = 1_000_000;
const DEFAULT_MAX_CONFLICTS: usize = 1_000_000;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let command = args
        .next()
        .ok_or_else(|| "expected solve, check-model, check-proof, or verify".to_string())?;
    match command.as_str() {
        "solve" => run_solve(args.collect()),
        "check-model" => run_check_model(args.collect()),
        "check-proof" => run_check_proof(args.collect()),
        "verify" => run_verify(args.collect()),
        _ => Err(format!("unknown command {command}")),
    }
}

#[derive(Clone, Copy)]
struct CliLimits {
    max_vars: usize,
    max_clauses: usize,
    max_literals: usize,
    solve: SolveLimits,
}

impl Default for CliLimits {
    fn default() -> Self {
        Self {
            max_vars: DEFAULT_MAX_VARS,
            max_clauses: DEFAULT_MAX_CLAUSES,
            max_literals: DEFAULT_MAX_LITERALS,
            solve: SolveLimits {
                max_decisions: DEFAULT_MAX_DECISIONS,
                max_conflicts: DEFAULT_MAX_CONFLICTS,
            },
        }
    }
}

fn parse_limits(args: &[String]) -> Result<(CliLimits, Vec<String>), String> {
    let mut limits = CliLimits::default();
    let mut positional = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        let target = match option {
            "--max-vars" => Some(&mut limits.max_vars),
            "--max-clauses" => Some(&mut limits.max_clauses),
            "--max-literals" => Some(&mut limits.max_literals),
            "--max-decisions" => Some(&mut limits.solve.max_decisions),
            "--max-conflicts" => Some(&mut limits.solve.max_conflicts),
            _ => None,
        };
        if let Some(target) = target {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| format!("missing value for {option}"))?
                .parse::<usize>()
                .map_err(|_| format!("invalid value for {option}"))?;
            *target = value;
        } else if option.starts_with('-') && option != "-" {
            return Err(format!("unknown option {option}"));
        } else {
            positional.push(args[index].clone());
        }
        index += 1;
    }
    Ok((limits, positional))
}

fn read_input(path: Option<&str>) -> Result<String, String> {
    match path {
        Some(path) if path != "-" => {
            fs::read_to_string(path).map_err(|error| format!("cannot read {path}: {error}"))
        }
        _ => {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .map_err(|error| format!("cannot read stdin: {error}"))?;
            Ok(input)
        }
    }
}

fn parse_formula(input: &str, limits: CliLimits) -> Result<Formula, String> {
    parse_dimacs(
        input,
        limits.max_vars,
        limits.max_clauses,
        limits.max_literals,
    )
    .map_err(|error| error.to_string())
}

fn run_solve(args: Vec<String>) -> Result<(), String> {
    let (limits, positional) = parse_limits(&args)?;
    if positional.len() > 1 {
        return Err("usage: cdcl-cnf-solver solve [limits] [DIMACS-file|-]".into());
    }
    let input = read_input(positional.first().map(String::as_str))?;
    let formula = parse_formula(&input, limits)?;
    match solve(&formula, limits.solve) {
        SolveResult::Sat(model) => {
            println!("s SATISFIABLE");
            print!("v");
            for variable in 1..=formula.num_vars {
                let value = *model
                    .get(variable)
                    .ok_or_else(|| "solver returned an incomplete model".to_string())?;
                let literal = if value {
                    variable as i32
                } else {
                    -(variable as i32)
                };
                print!(" {literal}");
            }
            println!(" 0");
        }
        SolveResult::Unsat { proof } => {
            println!("s UNSATISFIABLE");
            for clause in proof {
                print!("a");
                for literal in clause {
                    print!(" {literal}");
                }
                println!(" 0");
            }
        }
        SolveResult::Unknown => println!("s UNKNOWN"),
    }
    Ok(())
}

fn run_check_model(args: Vec<String>) -> Result<(), String> {
    let (limits, positional) = parse_limits(&args)?;
    if positional.len() != 2 {
        return Err("usage: cdcl-cnf-solver check-model [limits] DIMACS-file MODEL-file".into());
    }
    let formula = parse_formula(&read_input(Some(&positional[0]))?, limits)?;
    let model_text = read_input(Some(&positional[1]))?;
    let model = parse_model(&model_text, formula.num_vars)?;
    if cdcl_cnf_solver::checker::check_model(&formula, &model) {
        println!("s MODEL VALID");
        Ok(())
    } else {
        Err("model does not satisfy the formula".into())
    }
}

fn parse_model(input: &str, num_vars: usize) -> Result<Vec<bool>, String> {
    let mut model = vec![false; num_vars + 1];
    let mut seen = vec![false; num_vars + 1];
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('c') || trimmed.starts_with('s') {
            continue;
        }
        for token in trimmed
            .strip_prefix('v')
            .unwrap_or(trimmed)
            .split_whitespace()
        {
            if token == "0" {
                continue;
            }
            let literal = token
                .parse::<i64>()
                .map_err(|_| format!("invalid model literal {token}"))?;
            let variable = literal.unsigned_abs() as usize;
            if variable == 0 || variable > num_vars {
                return Err(format!("model literal {literal} is out of range"));
            }
            let value = literal > 0;
            if seen[variable] && model[variable] != value {
                return Err(format!("model assigns variable {variable} twice"));
            }
            seen[variable] = true;
            model[variable] = value;
        }
    }
    if seen[1..].iter().any(|value| !value) {
        return Err("model omits one or more variables".into());
    }
    Ok(model)
}

fn run_check_proof(args: Vec<String>) -> Result<(), String> {
    let (limits, positional) = parse_limits(&args)?;
    if positional.len() != 2 {
        return Err("usage: cdcl-cnf-solver check-proof [limits] DIMACS-file PROOF-file".into());
    }
    let formula = parse_formula(&read_input(Some(&positional[0]))?, limits)?;
    let proof = parse_proof(&read_input(Some(&positional[1]))?, formula.num_vars)?;
    if cdcl_cnf_solver::checker::check_proof(&formula, &proof) {
        println!("s PROOF VALID");
        Ok(())
    } else {
        Err("proof is not a valid deletion-free RUP refutation".into())
    }
}

fn parse_proof(input: &str, num_vars: usize) -> Result<Vec<Vec<i32>>, String> {
    let mut proof = Vec::new();
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('c') || trimmed.starts_with('s') {
            continue;
        }
        let clause_text = trimmed
            .strip_prefix("add ")
            .or_else(|| trimmed.strip_prefix('a'))
            .unwrap_or(trimmed);
        let mut clause = Vec::new();
        let mut terminated = false;
        for token in clause_text.split_whitespace() {
            let literal = token
                .parse::<i64>()
                .map_err(|_| format!("invalid proof literal {token}"))?;
            if literal == 0 {
                terminated = true;
                break;
            }
            if literal.unsigned_abs() as usize > num_vars {
                return Err(format!("proof literal {literal} is out of range"));
            }
            clause.push(literal as i32);
        }
        if !terminated {
            return Err("proof clause is missing its zero terminator".into());
        }
        proof.push(clause);
    }
    Ok(proof)
}

fn run_verify(args: Vec<String>) -> Result<(), String> {
    let mut seed = 1809u64;
    let mut formulas = 3000usize;
    let mut max_vars = 12usize;
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        index += 1;
        let value = args
            .get(index)
            .ok_or_else(|| format!("missing value for {option}"))?;
        match option {
            "--seed" => seed = value.parse().map_err(|_| "invalid --seed".to_string())?,
            "--formulas" => {
                formulas = value
                    .parse()
                    .map_err(|_| "invalid --formulas".to_string())?
            }
            "--max-vars" => {
                max_vars = value
                    .parse()
                    .map_err(|_| "invalid --max-vars".to_string())?
            }
            _ => return Err(format!("unknown option {option}")),
        }
        index += 1;
    }
    if max_vars > 20 {
        return Err("verify max-vars must be at most 20 for exhaustive search".into());
    }
    let limits = SolveLimits {
        max_decisions: 1_000_000,
        max_conflicts: 1_000_000,
    };
    for case_index in 0..formulas {
        let formula = random_formula(&mut seed, max_vars)?;
        let expected = cdcl_cnf_solver::oracle::exhaustive_model(&formula);
        match (solve(&formula, limits), expected) {
            (SolveResult::Sat(model), Some(_)) => {
                if !cdcl_cnf_solver::checker::check_model(&formula, &model) {
                    return Err(format!(
                        "formula {case_index}: solver returned invalid model"
                    ));
                }
            }
            (SolveResult::Unsat { proof }, None) => {
                if !cdcl_cnf_solver::checker::check_proof(&formula, &proof) {
                    return Err(format!("formula {case_index}: invalid RUP proof"));
                }
            }
            (SolveResult::Unknown, _) => {
                return Err(format!("formula {case_index}: unexpected UNKNOWN"))
            }
            (SolveResult::Sat(_), None) => {
                return Err(format!(
                    "formula {case_index}: SAT disagrees with exhaustive search"
                ))
            }
            (SolveResult::Unsat { .. }, Some(_)) => {
                return Err(format!(
                    "formula {case_index}: UNSAT disagrees with exhaustive search"
                ))
            }
        }
    }
    verify_budget_outcomes()?;
    println!(
        "verified {formulas} formulas with exhaustive search, model checking, and RUP checking"
    );
    println!("decision and conflict budget exhaustion returned UNKNOWN");
    Ok(())
}

fn random_formula(seed: &mut u64, max_vars: usize) -> Result<Formula, String> {
    let num_vars = if max_vars == 0 {
        0
    } else {
        (next_random(seed) as usize % max_vars) + 1
    };
    let clause_count = if num_vars == 0 {
        (next_random(seed) % 4) as usize
    } else {
        next_random(seed) as usize % (num_vars * 4 + 1)
    };
    let mut dimacs = format!("p cnf {num_vars} {clause_count}\n");
    for _ in 0..clause_count {
        let width = if num_vars == 0 {
            0
        } else {
            next_random(seed) as usize % (num_vars.min(5) + 1)
        };
        for _ in 0..width {
            let variable = (next_random(seed) as usize % num_vars) + 1;
            let literal = if next_random(seed) & 1 == 0 {
                variable as i32
            } else {
                -(variable as i32)
            };
            dimacs.push_str(&format!("{literal} "));
        }
        dimacs.push_str("0\n");
    }
    parse_dimacs(
        &dimacs,
        max_vars,
        max_vars.saturating_mul(4).max(4),
        100_000,
    )
    .map_err(|error| error.to_string())
}

fn next_random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn verify_budget_outcomes() -> Result<(), String> {
    let decision_formula = Formula {
        num_vars: 2,
        clauses: vec![vec![1, 2]],
    };
    let decision_limited = solve(
        &decision_formula,
        SolveLimits {
            max_decisions: 0,
            max_conflicts: 10,
        },
    );
    if !matches!(decision_limited, SolveResult::Unknown) {
        return Err("decision budget exhaustion did not return UNKNOWN".into());
    }
    let conflict_formula = Formula {
        num_vars: 1,
        clauses: vec![vec![1], vec![-1]],
    };
    let conflict_limited = solve(
        &conflict_formula,
        SolveLimits {
            max_decisions: 10,
            max_conflicts: 0,
        },
    );
    if !matches!(conflict_limited, SolveResult::Unknown) {
        return Err("conflict budget exhaustion did not return UNKNOWN".into());
    }
    Ok(())
}
