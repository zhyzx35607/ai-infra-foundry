use fenced_lease_core::{replay, Event};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() {
    let path = env::args().nth(1);
    let mut input = String::new();
    let read = if let Some(path) = path {
        fs::read_to_string(path)
            .map(|s| {
                input = s;
            })
            .map_err(|e| e.to_string())
    } else {
        io::stdin()
            .read_to_string(&mut input)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    if let Err(e) = read {
        eprintln!("input error: {e}");
        std::process::exit(2);
    }
    let mut events = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        match serde_json::from_str::<Event>(line) {
            Ok(event) => events.push(event),
            Err(e) => {
                eprintln!("line {}: {e}", line_no + 1);
                std::process::exit(2);
            }
        }
    }
    let report = replay(&events);
    println!("transitions:");
    for t in &report.transitions {
        println!("  {}", serde_json::to_string(t).unwrap());
    }
    println!("events:");
    for row in &report.rows {
        println!(
            "  t={} #{} {}: {}",
            row.at, row.index, row.action, row.outcome
        );
    }
    println!(
        "accepted_writes={} rejected_writes={} invariant_violations={}",
        report.accepted_writes.len(),
        report.rejected_writes,
        report.invariant_violations.len()
    );
    for violation in report.invariant_violations {
        println!("VIOLATION: {violation}");
    }
}
