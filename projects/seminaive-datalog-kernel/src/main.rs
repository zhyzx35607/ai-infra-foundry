use seminaive_datalog_kernel::ast::{Atom, Program, Query, Rule, Term};
use seminaive_datalog_kernel::reference::evaluate_naive_with_work;
use seminaive_datalog_kernel::{
    evaluate, parse_program, parse_query, query, validate_query_arity, Config, Evaluation,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
use std::io::{self, Read};
use std::process::ExitCode;

const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct RunRequest {
    program: String,
    query: String,
    max_facts: Option<usize>,
    max_iterations: Option<usize>,
}

fn main() -> ExitCode {
    let mut arguments = env::args().skip(1);
    let Some(command) = arguments.next() else {
        eprintln!("usage: seminaive-datalog-kernel <run|verify> [options]");
        return ExitCode::from(2);
    };

    let result = match command.as_str() {
        "run" if arguments.next().is_none() => run_json(),
        "verify" => verify_command(arguments.collect()),
        _ => Err("usage: seminaive-datalog-kernel <run|verify> [options]".into()),
    };

    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

fn run_json() -> Result<Value, String> {
    let mut input = String::new();
    io::stdin()
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_string(&mut input)
        .map_err(|error| format!("failed to read request: {error}"))?;
    if input.len() as u64 > MAX_REQUEST_BYTES {
        return Err("JSON request exceeds byte limit".into());
    }

    let request: RunRequest =
        serde_json::from_str(&input).map_err(|error| format!("invalid JSON request: {error}"))?;
    let program = parse_program(&request.program).map_err(|error| error.to_string())?;
    let query_ast = parse_query(&request.query).map_err(|error| error.to_string())?;
    validate_query_arity(&program, &query_ast).map_err(|error| error.to_string())?;
    let config = Config {
        max_facts: request.max_facts.unwrap_or(Config::default().max_facts),
        max_iterations: request
            .max_iterations
            .unwrap_or(Config::default().max_iterations),
    };
    let evaluation = evaluate(&program, &config);
    Ok(evaluation_json(&evaluation, &query_ast))
}

fn evaluation_json(evaluation: &Evaluation, query_ast: &Query) -> Value {
    let answers = query(evaluation, query_ast);
    json!({
        "complete": evaluation.complete,
        "reason": evaluation.reason,
        "answers": answers,
        "stats": {
            "iterations": evaluation.stats.iterations,
            "rule_work": evaluation.stats.rule_work,
            "tuple_candidates": evaluation.stats.tuple_candidates,
            "derived_facts": evaluation.stats.derived_facts,
            "facts": evaluation.stats.facts
        }
    })
}

fn verify_command(arguments: Vec<String>) -> Result<Value, String> {
    let mut seed = 731_u64;
    let mut graphs = 100_usize;
    let mut require_reference_equality = false;
    let mut cursor = 0;
    while cursor < arguments.len() {
        match arguments[cursor].as_str() {
            "--seed" => {
                seed = parse_option(&arguments, &mut cursor, "--seed")?;
            }
            "--graphs" => {
                graphs = parse_option(&arguments, &mut cursor, "--graphs")?;
            }
            "--require-reference-equality" => {
                require_reference_equality = true;
                cursor += 1;
            }
            option => return Err(format!("unknown verify option `{option}`")),
        }
    }
    if graphs == 0 || graphs > 100_000 {
        return Err("--graphs must be between 1 and 100000".into());
    }

    let mut rng = SeededRandom::new(seed);
    let mut reachability = WorkloadTotals::new();
    for graph_index in 0..graphs {
        let program = reachability_program(&mut rng);
        let evaluation = evaluate(&program, &Config::default());
        let reference = evaluate_naive_with_work(&program);
        reachability.record(&evaluation, reference.rule_work, &reference.relations);
        if require_reference_equality && !reachability.last_equal {
            return Err(format!(
                "reachability graph {} differs from naive reference",
                graph_index + 1
            ));
        }
        if !evaluation.complete {
            return Err(format!(
                "reachability graph {} exceeded evaluator budget: {}",
                graph_index + 1,
                evaluation.reason.as_deref().unwrap_or("unknown reason")
            ));
        }
    }

    let mut mutual = WorkloadTotals::new();
    let mutual_program = mutual_recursion_program();
    compare_one(
        &mut mutual,
        &mutual_program,
        require_reference_equality,
        "mutual_recursion",
    )?;

    let mut multiway = WorkloadTotals::new();
    let multiway_program = multiway_join_program();
    compare_one(
        &mut multiway,
        &multiway_program,
        require_reference_equality,
        "multiway_join",
    )?;

    let all_equal = reachability.all_equal && mutual.all_equal && multiway.all_equal;
    Ok(json!({
        "verified": !require_reference_equality || all_equal,
        "reference_equal": all_equal,
        "seed": seed,
        "graphs": graphs,
        "workloads": [
            reachability.as_json("reachability"),
            mutual.as_json("mutual_recursion"),
            multiway.as_json("multiway_join")
        ]
    }))
}

fn parse_option<T: std::str::FromStr>(
    arguments: &[String],
    cursor: &mut usize,
    option: &str,
) -> Result<T, String> {
    let value = arguments
        .get(*cursor + 1)
        .ok_or_else(|| format!("{option} requires a value"))?;
    *cursor += 2;
    value
        .parse()
        .map_err(|_| format!("invalid value for {option}: `{value}`"))
}

fn compare_one(
    totals: &mut WorkloadTotals,
    program: &Program,
    require_reference_equality: bool,
    name: &str,
) -> Result<(), String> {
    let evaluation = evaluate(program, &Config::default());
    let reference = evaluate_naive_with_work(program);
    totals.record(&evaluation, reference.rule_work, &reference.relations);
    if !evaluation.complete {
        return Err(format!(
            "{name} exceeded evaluator budget: {}",
            evaluation.reason.as_deref().unwrap_or("unknown reason")
        ));
    }
    if require_reference_equality && !totals.last_equal {
        return Err(format!("{name} differs from naive reference"));
    }
    Ok(())
}

struct WorkloadTotals {
    cases: usize,
    all_equal: bool,
    last_equal: bool,
    naive_rule_work: u64,
    semi_naive_rule_work: u64,
    iterations: u64,
    derived_facts: u64,
}

impl WorkloadTotals {
    fn new() -> Self {
        Self {
            cases: 0,
            all_equal: true,
            last_equal: true,
            naive_rule_work: 0,
            semi_naive_rule_work: 0,
            iterations: 0,
            derived_facts: 0,
        }
    }

    fn record(
        &mut self,
        evaluation: &Evaluation,
        naive_rule_work: u64,
        naive_relations: &std::collections::BTreeMap<
            String,
            std::collections::BTreeSet<Vec<String>>,
        >,
    ) {
        self.cases += 1;
        self.last_equal = evaluation.relations == *naive_relations;
        self.all_equal &= self.last_equal;
        self.naive_rule_work = self.naive_rule_work.saturating_add(naive_rule_work);
        self.semi_naive_rule_work = self
            .semi_naive_rule_work
            .saturating_add(evaluation.stats.rule_work);
        self.iterations = self
            .iterations
            .saturating_add(evaluation.stats.iterations as u64);
        self.derived_facts = self
            .derived_facts
            .saturating_add(evaluation.stats.derived_facts as u64);
    }

    fn as_json(&self, name: &str) -> Value {
        json!({
            "name": name,
            "cases": self.cases,
            "reference_equal": self.all_equal,
            "naive_rule_work": self.naive_rule_work,
            "semi_naive_rule_work": self.semi_naive_rule_work,
            "iterations": self.iterations,
            "derived_facts": self.derived_facts
        })
    }
}

struct SeededRandom(u64);

impl SeededRandom {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

fn reachability_program(rng: &mut SeededRandom) -> Program {
    let node_count = 4 + (rng.next() % 7) as usize;
    let mut facts = Vec::new();
    for from in 0..node_count {
        for to in 0..node_count {
            if rng.next().is_multiple_of(5) {
                facts.push(fact("edge", &[from.to_string(), to.to_string()]));
            }
        }
    }
    Program {
        facts,
        rules: vec![
            rule(
                atom("path", &[var("X"), var("Y")]),
                vec![atom("edge", &[var("X"), var("Y")])],
            ),
            rule(
                atom("path", &[var("X"), var("Z")]),
                vec![
                    atom("path", &[var("X"), var("Y")]),
                    atom("edge", &[var("Y"), var("Z")]),
                ],
            ),
        ],
    }
}

fn mutual_recursion_program() -> Program {
    Program {
        facts: [
            fact("edge", &["a", "b"]),
            fact("edge", &["b", "c"]),
            fact("edge", &["c", "d"]),
            fact("edge", &["d", "a"]),
            fact("edge", &["b", "d"]),
        ]
        .into(),
        rules: vec![
            rule(
                atom("red", &[var("X"), var("Y")]),
                vec![atom("edge", &[var("X"), var("Y")])],
            ),
            rule(
                atom("blue", &[var("X"), var("Y")]),
                vec![atom("red", &[var("X"), var("Y")])],
            ),
            rule(
                atom("red", &[var("X"), var("Z")]),
                vec![
                    atom("blue", &[var("X"), var("Y")]),
                    atom("edge", &[var("Y"), var("Z")]),
                ],
            ),
        ],
    }
}

fn multiway_join_program() -> Program {
    Program {
        facts: [
            fact("left", &["a", "b"]),
            fact("left", &["a", "c"]),
            fact("left", &["b", "c"]),
            fact("middle", &["b", "d"]),
            fact("middle", &["c", "d"]),
            fact("middle", &["c", "e"]),
            fact("right", &["d", "z"]),
            fact("right", &["e", "y"]),
        ]
        .into(),
        rules: vec![rule(
            atom("joined", &[var("X"), var("W")]),
            vec![
                atom("left", &[var("X"), var("Y")]),
                atom("middle", &[var("Y"), var("Z")]),
                atom("right", &[var("Z"), var("W")]),
            ],
        )],
    }
}

fn atom(predicate: &str, terms: &[Term]) -> Atom {
    Atom {
        predicate: predicate.into(),
        terms: terms.to_vec(),
    }
}

fn fact(predicate: &str, values: &[impl AsRef<str>]) -> Atom {
    Atom {
        predicate: predicate.into(),
        terms: values
            .iter()
            .map(|value| Term::Constant(value.as_ref().into()))
            .collect(),
    }
}

fn var(name: &str) -> Term {
    Term::Variable(name.into())
}

fn rule(head: Atom, body: Vec<Atom>) -> Rule {
    Rule { head, body }
}
