use async_profile_merger::{merge, read_profile};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, Write};

fn main() {
    if let Err(error) = run() {
        eprintln!("async-profile-merger: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("merge") | Some("summary") => {
            let command = env::args().nth(1).unwrap_or_default();
            let input = args.next().ok_or_else(usage)?;
            let mut output = None;
            while let Some(argument) = args.next() {
                if argument == "-o" || argument == "--output" {
                    output = Some(args.next().ok_or("--output requires a path")?);
                } else {
                    return Err(format!("unexpected argument {argument:?}\n{}", usage()));
                }
            }
            let file = fs::File::open(&input).map_err(|error| format!("open {input}: {error}"))?;
            let profile = read_profile(file).map_err(|error| format!("parse {input}: {error}"))?;
            let report = merge(&profile)?;
            let value = serde_json::to_value(report).map_err(|error| error.to_string())?;
            let rendered = if command == "summary" {
                let summary = value
                    .get("totals")
                    .ok_or("merge report does not contain totals")?;
                serde_json::to_vec_pretty(summary).map_err(|error| error.to_string())?
            } else {
                serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?
            };
            write_output(output.as_deref(), &rendered)
        }
        Some("generate") => {
            let output = args.next().ok_or_else(usage)?;
            let mut seed = 1_u64;
            let mut count = 16_usize;
            while let Some(argument) = args.next() {
                match argument.as_str() {
                    "--seed" => seed = parse_arg(&mut args, "--seed")?,
                    "--count" => count = parse_arg(&mut args, "--count")?,
                    _ => return Err(format!("unexpected argument {argument:?}\n{}", usage())),
                }
            }
            if count == 0 || count > 100_000 {
                return Err("--count must be between 1 and 100000".into());
            }
            let profile = synthetic_profile(seed, count);
            let rendered =
                serde_json::to_vec_pretty(&profile).map_err(|error| error.to_string())?;
            write_output(Some(&output), &rendered)
        }
        _ => Err(usage()),
    }
}

fn parse_arg<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    name: &str,
) -> Result<T, String> {
    args.next()
        .ok_or_else(|| format!("{name} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {name}"))
}

fn write_output(path: Option<&str>, bytes: &[u8]) -> Result<(), String> {
    if let Some(path) = path {
        fs::write(path, bytes).map_err(|error| format!("write {path}: {error}"))
    } else {
        let mut stdout = io::stdout().lock();
        stdout.write_all(bytes).map_err(|error| error.to_string())?;
        stdout.write_all(b"\n").map_err(|error| error.to_string())
    }
}

fn synthetic_profile(seed: u64, count: usize) -> Value {
    let mut state = seed;
    let mut transitions = Vec::with_capacity(count * 10);
    let mut samples = Vec::with_capacity(count * 4);
    for index in 0..count {
        let jitter = next_random(&mut state) % 7;
        let base = index as u64 * 20 + jitter;
        let task = format!("task-{index:06}");
        let child = format!("child-{index:06}");
        let first_thread = format!("worker-{}", index % 3);
        let second_thread = format!("worker-{}", (index + 1) % 3);
        transitions.extend([
            transition(
                base,
                &task,
                "spawn",
                None,
                Some("request"),
                Some(&first_thread),
            ),
            transition(base + 1, &task, "resume", None, None, Some(&first_thread)),
            transition(base + 3, &task, "suspend", None, None, Some(&first_thread)),
            transition(
                base + 4,
                &child,
                "spawn",
                Some(&task),
                Some("awaited_io"),
                Some(&first_thread),
            ),
            transition(
                base + 5,
                &child,
                "resume",
                Some(&task),
                None,
                Some(&first_thread),
            ),
        ]);
        samples.push(sample(
            base + 2,
            &first_thread,
            &task,
            vec!["server".into(), "handle".into()],
        ));
        samples.push(sample(
            base + 6,
            &first_thread,
            &child,
            vec!["server".into(), "handle".into(), "awaited_io".into()],
        ));
        transitions.push(transition(
            base + 7,
            &child,
            "suspend",
            None,
            None,
            Some(&first_thread),
        ));
        transitions.push(transition(
            base + 11,
            &child,
            "resume",
            None,
            None,
            Some(&second_thread),
        ));
        transitions.push(transition(
            base + 12,
            &child,
            "complete",
            None,
            None,
            Some(&second_thread),
        ));
        transitions.push(transition(
            base + 13,
            &task,
            "resume",
            None,
            None,
            Some(&second_thread),
        ));
        transitions.push(transition(
            base + 15,
            &task,
            "complete",
            None,
            None,
            Some(&second_thread),
        ));
        samples.push(sample(
            base + 14,
            &second_thread,
            &task,
            vec!["server".into(), "handle".into()],
        ));
    }
    transitions.sort_by(|left: &Value, right: &Value| {
        left["timestamp"]
            .as_u64()
            .cmp(&right["timestamp"].as_u64())
            .then_with(|| left["task_id"].as_str().cmp(&right["task_id"].as_str()))
            .then_with(|| left["kind"].as_str().cmp(&right["kind"].as_str()))
    });
    samples.sort_by(|left: &Value, right: &Value| {
        left["timestamp"]
            .as_u64()
            .cmp(&right["timestamp"].as_u64())
            .then_with(|| left["task_id"].as_str().cmp(&right["task_id"].as_str()))
    });
    json!({
        "schema_version": 1,
        "timestamp_unit": "ns",
        "transitions": transitions,
        "samples": samples
    })
}

fn transition(
    timestamp: u64,
    task_id: &str,
    kind: &str,
    parent: Option<&str>,
    name: Option<&str>,
    thread: Option<&str>,
) -> Value {
    json!({ "timestamp": timestamp, "task_id": task_id, "kind": kind, "parent_id": parent, "task_name": name, "thread_id": thread })
}

fn sample(timestamp: u64, thread_id: &str, task_id: &str, frames: Vec<String>) -> Value {
    json!({ "timestamp": timestamp, "thread_id": thread_id, "task_id": task_id, "frames": frames, "weight": 1 })
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn usage() -> String {
    "usage:\n  async-profile-merger merge <profile.json> [-o <report.json>]\n  async-profile-merger summary <profile.json> [-o <summary.json>]\n  async-profile-merger generate <profile.json> [--seed <u64>] [--count <1..100000>]".into()
}
