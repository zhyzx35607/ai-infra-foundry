use cgroup_v2_policy_planner::Fixture;
use std::{
    env, fs,
    io::{self, Read, Write},
};

const MAX_INPUT_BYTES: u64 = 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("cgroup-v2-policy-planner: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let input = if args.len() == 1 {
        let file = fs::File::open(&args[0])
            .map_err(|error| format!("cannot read fixture {}: {error}", args[0]))?;
        read_bounded(file)?
    } else if args.is_empty() {
        read_bounded(io::stdin().lock())?
    } else {
        return Err("usage: cgroup-v2-policy-planner [fixture.json]".into());
    };
    let fixtures: Vec<Fixture> = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let plans: Vec<_> = fixtures.iter().map(Fixture::plan).collect();
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &plans).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    Ok(())
}

fn read_bounded(reader: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("fixture input exceeds 1 MiB".into());
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}
