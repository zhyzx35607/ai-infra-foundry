use scalar_equality_saturation::expr::parse;
use scalar_equality_saturation::verify::{verify, VerifyConfig};
use scalar_equality_saturation::{expression_cost, extract, optimize, CostModel, Limits};
use std::collections::HashMap;
use std::time::Duration;

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    match command {
        "optimize" => optimize_command(&args[1..]),
        "eval" => eval_command(&args[1..]),
        "verify" => verify_command(&args[1..]),
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn optimize_command(args: &[String]) -> Result<(), String> {
    let expression_text = args.first().ok_or_else(usage)?;
    let expression = parse(expression_text).map_err(|error| error.to_string())?;
    let options = options(&args[1..])?;
    let costs = costs(&options)?;
    let limits = Limits {
        max_enodes: number(&options, "max-enodes", 10_000)?,
        max_iterations: number(&options, "max-iterations", 30)?,
        time_limit: Duration::from_millis(number(&options, "time-ms", 2_000)?),
    };
    let original_cost = expression_cost(&expression, costs).map_err(|error| error.to_string())?;
    let (graph, root, stats) = optimize(&expression, costs, limits)?;
    let extracted = extract(&graph, root, costs).map_err(|error| error.to_string())?;
    println!("original: {expression}");
    println!("original cost: {original_cost}");
    println!("extracted: {}", extracted.expr);
    println!("extracted cost: {}", extracted.cost);
    println!(
        "saturation: {} ({} iterations, {} applications, {} enodes, {} e-classes, {:.3} ms)",
        stats.reason,
        stats.iterations,
        stats.applications,
        stats.enodes,
        stats.eclasses,
        stats.elapsed.as_secs_f64() * 1_000.0
    );
    Ok(())
}

fn eval_command(args: &[String]) -> Result<(), String> {
    let expression_text = args.first().ok_or_else(usage)?;
    let expression = parse(expression_text).map_err(|error| error.to_string())?;
    let mut variables = HashMap::new();
    let mut index = 1;
    while index < args.len() {
        if args[index] != "--var" {
            return Err(format!("unknown eval option `{}`", args[index]));
        }
        let assignment = args.get(index + 1).ok_or("--var requires NAME=VALUE")?;
        let (name, value) = assignment
            .split_once('=')
            .ok_or("--var requires NAME=VALUE")?;
        if name.is_empty() {
            return Err("variable name cannot be empty".into());
        }
        variables.insert(
            name.to_owned(),
            value
                .parse::<i64>()
                .map_err(|_| format!("invalid i64 value in `{assignment}`"))?,
        );
        index += 2;
    }
    let value = expression
        .eval(&variables)
        .map_err(|error| error.to_string())?;
    println!("expression: {expression}");
    println!("value: {value}");
    Ok(())
}

fn verify_command(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let config = VerifyConfig {
        seed: number(&options, "seed", 144)?,
        expressions: number(&options, "expressions", 200)?,
        assignments: number(&options, "assignments", 50)?,
        max_enodes: number(&options, "max-enodes", 20_000)?,
    };
    let report = verify(config).map_err(|error| error.to_string())?;
    println!(
        "verified {} expressions across {} assignments (seed {})",
        report.expressions, report.assignments_checked, config.seed
    );
    println!("wrapping arithmetic: equivalent; rebuild consistency: clean; extracted cost: never increased");
    println!(
        "termination: saturated {}, node limit {}, iteration limit {}, time limit {}",
        report.saturated, report.node_limited, report.iteration_limited, report.time_limited
    );
    println!(
        "graph totals: {} enodes, max {} per expression, {} iterations",
        report.total_enodes, report.max_enodes_observed, report.total_iterations
    );
    Ok(())
}

fn options(args: &[String]) -> Result<HashMap<String, Vec<String>>, String> {
    let mut result = HashMap::<String, Vec<String>>::new();
    let mut index = 0;
    while index < args.len() {
        let key = args[index]
            .strip_prefix("--")
            .ok_or_else(|| format!("expected an option, got `{}`", args[index]))?;
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("--{key} requires a value"))?;
        result.entry(key.into()).or_default().push(value.clone());
        index += 2;
    }
    Ok(result)
}

fn number<T: std::str::FromStr>(
    options: &HashMap<String, Vec<String>>,
    key: &str,
    default: T,
) -> Result<T, String> {
    options
        .get(key)
        .and_then(|values| values.last())
        .map(|value| {
            value
                .parse()
                .map_err(|_| format!("invalid value for --{key}: `{value}`"))
        })
        .unwrap_or(Ok(default))
}

fn costs(options: &HashMap<String, Vec<String>>) -> Result<CostModel, String> {
    let model = CostModel {
        constant: number(options, "const-cost", 1)?,
        variable: number(options, "var-cost", 1)?,
        add: number(options, "add-cost", 1)?,
        multiply: number(options, "mul-cost", 2)?,
        negate: number(options, "neg-cost", 1)?,
    };
    model.validate().map_err(|error| error.to_string())
}

fn usage() -> String {
    "usage:\n  scalar-equality-saturation optimize EXPR [--max-enodes N] [--max-iterations N] [--time-ms N] [--add-cost N] [--mul-cost N]\n  scalar-equality-saturation eval EXPR [--var NAME=VALUE ...]\n  scalar-equality-saturation verify [--seed N] [--expressions N] [--assignments N] [--max-enodes N]".into()
}
