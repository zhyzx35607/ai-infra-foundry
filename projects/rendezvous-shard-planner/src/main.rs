use rendezvous_shard_planner::{
    compare, place_capacity_aware, place_unbounded, MovementReport, Node, Placement,
};
use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::process;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    All,
    AddNode,
    RemoveNode,
    WeightChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Rendezvous,
    Capacity,
}

struct Options {
    keys: usize,
    seed: u64,
    scenario: Scenario,
    mode: Mode,
    overload_limit: usize,
    include_assignments: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let options = parse_args()?;
    let keys = synthetic_keys(options.keys, options.seed);
    let before_nodes = baseline_nodes(options.keys);
    let before = place(&keys, &before_nodes, &options)?;
    let repeated_before = place(&keys, &before_nodes, &options)?;
    let baseline_repeatable = before.assignments == repeated_before.assignments;

    let selected = scenarios(options.scenario);
    let mut output = String::new();
    writeln!(
        &mut output,
        "{{\"seed\":{},\"key_count\":{},\"mode\":{},\"overload_limit_per_node\":{},\"baseline_repeatable\":{},\"scenarios\":[",
        options.seed,
        options.keys,
        json_string(match options.mode {
            Mode::Rendezvous => "rendezvous",
            Mode::Capacity => "capacity",
        }),
        options.overload_limit,
        baseline_repeatable
    )
    .map_err(|error| error.to_string())?;

    for (index, scenario) in selected.iter().enumerate() {
        let after_nodes = scenario_nodes(*scenario, options.keys);
        let after = place(&keys, &after_nodes, &options)?;
        let repeated_after = place(&keys, &after_nodes, &options)?;
        let report = compare(&before, &after);
        let repeatable = baseline_repeatable && after.assignments == repeated_after.assignments;
        if index > 0 {
            output.push_str(",\n");
        }
        write_scenario(
            &mut output,
            scenario_name(*scenario),
            &report,
            &before,
            &after,
            repeatable,
            options.include_assignments,
        )
        .map_err(|error| error.to_string())?;
    }
    output.push_str("]}\n");
    print!("{output}");
    Ok(())
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        keys: 1_000,
        seed: 7,
        scenario: Scenario::All,
        mode: Mode::Rendezvous,
        overload_limit: 0,
        include_assignments: false,
    };
    let mut arguments = env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!(
                    "Usage: rendezvous-shard-planner [--keys N] [--seed N] [--scenario all|add-node|remove-node|weight-change] [--mode rendezvous|capacity] [--overload-limit N] [--include-assignments]"
                );
                process::exit(0);
            }
            "--include-assignments" => options.include_assignments = true,
            "--keys" => {
                options.keys = parse_value(&mut arguments, "--keys")?;
                if options.keys == 0 || options.keys > 1_000_000 {
                    return Err("--keys must be between 1 and 1000000".to_owned());
                }
            }
            "--seed" => options.seed = parse_value(&mut arguments, "--seed")?,
            "--overload-limit" => {
                options.overload_limit = parse_value(&mut arguments, "--overload-limit")?
            }
            "--scenario" => {
                options.scenario = match next_value(&mut arguments, "--scenario")?.as_str() {
                    "all" => Scenario::All,
                    "add-node" => Scenario::AddNode,
                    "remove-node" => Scenario::RemoveNode,
                    "weight-change" => Scenario::WeightChange,
                    value => return Err(format!("unknown scenario {value:?}")),
                }
            }
            "--mode" => {
                options.mode = match next_value(&mut arguments, "--mode")?.as_str() {
                    "rendezvous" => Mode::Rendezvous,
                    "capacity" => Mode::Capacity,
                    value => return Err(format!("unknown mode {value:?}")),
                }
            }
            value => return Err(format!("unknown argument {value:?}; use --help")),
        }
    }
    Ok(options)
}

fn parse_value<T: std::str::FromStr>(
    arguments: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<T, String> {
    next_value(arguments, option)?
        .parse()
        .map_err(|_| format!("invalid value for {option}"))
}

fn next_value(
    arguments: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<String, String> {
    arguments
        .next()
        .ok_or_else(|| format!("missing value for {option}"))
}

fn synthetic_keys(count: usize, seed: u64) -> Vec<String> {
    let mut state = seed ^ 0x6a09_e667_f3bc_c909;
    (0..count)
        .map(|_| format!("key-{:016x}", next_random(&mut state)))
        .collect()
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn capacity_for(keys: usize) -> usize {
    (keys / 2 + keys % 2).max(1)
}

fn baseline_nodes(keys: usize) -> Vec<Node> {
    let capacity = capacity_for(keys);
    vec![
        Node::new("node-0".to_owned(), 1.0, capacity, true),
        Node::new("node-1".to_owned(), 1.5, capacity, true),
        Node::new("node-2".to_owned(), 0.75, capacity, true),
        Node::new("node-3".to_owned(), 2.0, capacity, true),
    ]
}

fn scenario_nodes(scenario: Scenario, keys: usize) -> Vec<Node> {
    let capacity = capacity_for(keys);
    let weights = match scenario {
        Scenario::All | Scenario::AddNode | Scenario::RemoveNode => [1.0, 1.5, 0.75, 2.0],
        Scenario::WeightChange => [1.0, 2.75, 0.75, 2.0],
    };
    let mut nodes = vec![
        Node::new("node-0".to_owned(), weights[0], capacity, true),
        Node::new("node-1".to_owned(), weights[1], capacity, true),
        Node::new("node-2".to_owned(), weights[2], capacity, true),
        Node::new("node-3".to_owned(), weights[3], capacity, true),
    ];
    match scenario {
        Scenario::All | Scenario::AddNode => {
            nodes.push(Node::new("node-4".to_owned(), 1.25, capacity, true));
        }
        Scenario::RemoveNode => {
            nodes.pop();
        }
        Scenario::WeightChange => {}
    }
    nodes
}

fn scenarios(scenario: Scenario) -> Vec<Scenario> {
    match scenario {
        Scenario::All => vec![
            Scenario::AddNode,
            Scenario::RemoveNode,
            Scenario::WeightChange,
        ],
        selected => vec![selected],
    }
}

fn scenario_name(scenario: Scenario) -> &'static str {
    match scenario {
        Scenario::All => "all",
        Scenario::AddNode => "add-node",
        Scenario::RemoveNode => "remove-node",
        Scenario::WeightChange => "weight-change",
    }
}

fn place(keys: &[String], nodes: &[Node], options: &Options) -> Result<Placement, String> {
    match options.mode {
        Mode::Rendezvous => place_unbounded(keys, nodes, options.seed),
        Mode::Capacity => place_capacity_aware(keys, nodes, options.seed, options.overload_limit),
    }
    .map_err(|error| error.to_string())
}

fn write_scenario(
    output: &mut String,
    name: &str,
    report: &MovementReport,
    before: &Placement,
    after: &Placement,
    repeatable: bool,
    include_assignments: bool,
) -> std::fmt::Result {
    write!(
        output,
        "{{\"name\":{},\"moved\":{},\"unchanged\":{},\"added\":{},\"removed\":{},\"movement_ratio\":{},\"repeatable\":{},\"loads_before\":{},\"loads_after\":{},\"overloaded_before\":{},\"overloaded_after\":{},\"moved_keys\":[",
        json_string(name),
        report.moved,
        report.unchanged,
        report.added,
        report.removed,
        report.movement_ratio,
        repeatable,
        json_map(&before.loads),
        json_map(&after.loads),
        json_map(&before.overloaded),
        json_map(&after.overloaded),
    )?;
    for (index, key) in report.moved_keys.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str(&json_string(key));
    }
    output.push(']');
    if include_assignments {
        write!(
            output,
            ",\"assignments_before\":{},\"assignments_after\":{}",
            json_assignments(&before.assignments),
            json_assignments(&after.assignments)
        )?;
    }
    output.push('}');
    Ok(())
}

fn json_map<V: ToString>(map: &BTreeMap<String, V>) -> String {
    let mut encoded = String::from("{");
    for (index, (key, value)) in map.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        write!(encoded, "{}:{}", json_string(key), value.to_string())
            .expect("writing to a string cannot fail");
    }
    encoded.push('}');
    encoded
}

fn json_assignments(map: &BTreeMap<String, String>) -> String {
    let mut encoded = String::from("{");
    for (index, (key, value)) in map.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        write!(encoded, "{}:{}", json_string(key), json_string(value))
            .expect("writing to a string cannot fail");
    }
    encoded.push('}');
    encoded
}

fn json_string(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() + 2);
    encoded.push('"');
    for character in value.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\u{08}' => encoded.push_str("\\b"),
            '\u{0c}' => encoded.push_str("\\f"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            character if character <= '\u{1f}' => {
                write!(encoded, "\\u{:04x}", character as u32)
                    .expect("writing to a string cannot fail");
            }
            character => encoded.push(character),
        }
    }
    encoded.push('"');
    encoded
}
