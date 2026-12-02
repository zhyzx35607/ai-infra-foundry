use fault_schedule_generator::{generate, to_jsonl, validate, Config, Schedule};
use std::{env, fs, io::{self, BufRead, Write}, process};
fn fail(message: impl std::fmt::Display) -> ! { eprintln!("error: {message}"); process::exit(2) }
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 { fail("usage: fault-schedule-generator generate CONFIG.json | validate SCHEDULE.jsonl | summarize SCHEDULE.jsonl"); }
    match args[1].as_str() {
        "generate" => {
            let config: Config = serde_json::from_str(&fs::read_to_string(&args[2]).unwrap_or_else(|e| fail(e))).unwrap_or_else(|e| fail(e));
            let schedule = generate(&config).unwrap_or_else(|e| fail(e));
            print!("{}", to_jsonl(&schedule).unwrap_or_else(|e| fail(e)));
        }
        "validate" | "summarize" => {
            let file = fs::File::open(&args[2]).unwrap_or_else(|e| fail(e));
            let mut events = Vec::new();
            for (i, line) in io::BufReader::new(file).lines().enumerate() {
                let line = line.unwrap_or_else(|e| fail(e)); if line.trim().is_empty() { continue; }
                events.push(serde_json::from_str(&line).unwrap_or_else(|e| fail(format!("line {}: {e}", i + 1))));
            }
            let duration = events.iter().map(|e: &fault_schedule_generator::Event| e.end).max().unwrap_or(1);
            let schedule = Schedule { seed: 0, duration, events };
            validate(&schedule, 1_000_000).unwrap_or_else(|e| fail(e));
            if args[1] == "validate" { println!("valid: {} events, duration {}", schedule.events.len(), schedule.duration); }
            else { let mut counts = std::collections::BTreeMap::new(); for e in &schedule.events { *counts.entry(match e.fault { fault_schedule_generator::Fault::Delay { .. } => "delay", fault_schedule_generator::Fault::Loss => "loss", fault_schedule_generator::Fault::Duplicate { .. } => "duplicate", fault_schedule_generator::Fault::Restart => "restart" }).or_insert(0usize) += 1; } println!("events={} duration={} faults={:?}", schedule.events.len(), schedule.duration, counts); }
        }
        _ => fail("expected generate, validate, or summarize"),
    }
    let _ = io::stdout().flush();
}
