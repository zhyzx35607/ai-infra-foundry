use cgroup_v2_policy_planner::Fixture;
use std::{
    env, fs,
    io::{self, Read},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("cgroup-v2-policy-planner: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let input = if args.len() == 1 {
        fs::read_to_string(&args[0]).map_err(|e| format!("cannot read fixture {}: {e}", args[0]))?
    } else if args.is_empty() {
        let mut input = String::new();
        io::stdin()
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        input
    } else {
        return Err("usage: cgroup-v2-policy-planner [fixture.json]".into());
    };
    if input.len() > 1_048_576 {
        return Err("fixture input exceeds 1 MiB".into());
    }
    let fixtures: Vec<Fixture> = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let plans: Vec<_> = fixtures.iter().map(Fixture::plan).collect();
    serde_json::to_writer(io::stdout().lock(), &plans).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
