use resilience_state_machine::{parse_jsonl, replay, Policy};
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2
        || args.len() > 3
        || (args.first().is_some_and(|arg| arg != "compare") && args.len() == 3)
    {
        return Err("usage: resilience-replay compare EVENTS.jsonl [POLICIES.jsonl]".into());
    }
    let events = parse_jsonl(BufReader::new(File::open(&args[1])?))?;
    let policies: Vec<Policy> = if let Some(path) = args.get(2) {
        BufReader::new(File::open(path)?)
            .lines()
            .filter(|line| line.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(true))
            .map(|line| Ok(serde_json::from_str(&line?)?))
            .collect::<Result<_, Box<dyn std::error::Error>>>()?
    } else {
        vec![Policy {
            name: "default".into(),
            failure_threshold: 3,
            window_ms: 1000,
            open_ms: 500,
            half_open_probes: 2,
            concurrency: 8,
            queue_limit: 16,
        }]
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for p in policies {
        p.validate()
            .map_err(|error| format!("invalid policy {}: {error}", p.name))?;
        serde_json::to_writer(&mut out, &replay(&p, &events))?;
        writeln!(out)?;
    }
    Ok(())
}
