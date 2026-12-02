use kafka_group_rebalance_sim::{
    compare, generate, read_scenarios, simulate, Strategy, FORMAT_VERSION,
};
use std::env;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("generate") if args.len() == 6 => {
            let scenario = generate(parse(&args[1], "seed")?, parse(&args[2], "partitions")?, parse(&args[3], "members")?, parse(&args[4], "changes")?)?;
            let mut out = BufWriter::new(File::create(&args[5]).map_err(|e| e.to_string())?);
            serde_json::to_writer(&mut out, &scenario).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
            Ok(())
        }
        Some("compare") if args.len() == 3 => {
            let scenarios = read_scenarios(BufReader::new(File::open(&args[1]).map_err(|e| e.to_string())?))?;
            let mut out = BufWriter::new(File::create(&args[2]).map_err(|e| e.to_string())?);
            for scenario in scenarios { for report in compare(&scenario)? { serde_json::to_writer(&mut out, &report).map_err(|e| e.to_string())?; out.write_all(b"\n").map_err(|e| e.to_string())?; } }
            Ok(())
        }
        Some("simulate") if args.len() == 4 => {
            let scenarios = read_scenarios(BufReader::new(File::open(&args[1]).map_err(|e| e.to_string())?))?;
            let strategy = match args[2].as_str() { "range" => Strategy::Range, "round_robin" => Strategy::RoundRobin, "sticky" => Strategy::Sticky, _ => return Err("strategy must be range, round_robin, or sticky".into()) };
            let mut out = BufWriter::new(File::create(&args[3]).map_err(|e| e.to_string())?);
            for scenario in scenarios { let report = simulate(&scenario, strategy)?; serde_json::to_writer(&mut out, &report).map_err(|e| e.to_string())?; out.write_all(b"\n").map_err(|e| e.to_string())?; }
            Ok(())
        }
        _ => Err(format!("usage: kafka-group-rebalance-sim generate SEED PARTITIONS MEMBERS CHANGES OUTPUT.jsonl | compare SCENARIO.jsonl OUTPUT.jsonl | simulate SCENARIO.jsonl STRATEGY OUTPUT.jsonl (format version {FORMAT_VERSION})")),
    }
}

fn parse<T: std::str::FromStr>(value: &str, name: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid {name}: {value}"))
}
