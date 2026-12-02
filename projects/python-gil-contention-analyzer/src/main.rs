use python_gil_contention_analyzer::{core, generator, parser};
use std::{env, fs::File, io::{self, Read}};

fn main() {
    if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); }
}

fn run() -> Result<(), String> {
    let mut max_bytes = 16 * 1024 * 1024usize;
    let mut max_events = 1_000_000usize;
    let mut seed = None;
    let mut count = 100usize;
    let mut path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-bytes" => max_bytes = value(&mut args, &arg)?,
            "--max-events" => max_events = value(&mut args, &arg)?,
            "--seed" => seed = Some(value(&mut args, &arg)?),
            "--count" => count = value(&mut args, &arg)?,
            "-" => path = Some(arg),
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if path.is_none() => path = Some(arg),
            _ => return Err("only one input path is allowed".into()),
        }
    }
    let events: Vec<core::Event> = if let Some(seed) = seed {
        let lines = generator::generate(seed, 3, u32::try_from(count).map_err(|_| "count too large")?);
        let generated = lines.join("\n");
        if generated.len() > max_bytes { return Err(format!("generated trace exceeds max_bytes ({max_bytes})")); }
        if lines.len() > max_events { return Err(format!("event count exceeds max_events ({max_events})")); }
        let parsed = parser::parse(generated.as_bytes(), max_bytes, max_events)?;
        parsed.events.into_iter().map(|event| core::Event {
            ts_ns: event.timestamp_ns, thread: event.thread_id.to_string(),
            kind: match event.event {
                parser::EventKind::ThreadStart => core::EventKind::ThreadStart,
                parser::EventKind::ThreadEnd => core::EventKind::ThreadEnd,
                parser::EventKind::Acquire => core::EventKind::Acquire,
                parser::EventKind::Release => core::EventKind::Release,
                parser::EventKind::Runnable | parser::EventKind::Scheduled => core::EventKind::Runnable,
                parser::EventKind::Blocked => core::EventKind::Blocked,
            },
        }).collect()
    } else {
        let mut bytes = Vec::new();
        match path.as_deref() {
            Some("-") | None => io::stdin().take(max_bytes.saturating_add(1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?,
            Some(name) => File::open(name).map_err(|e| e.to_string())?.take(max_bytes.saturating_add(1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?,
        };
        let parsed = parser::parse(bytes.as_slice(), max_bytes, max_events)?;
        if !parsed.diagnostics.is_empty() { return Err(parsed.diagnostics.join("; ")); }
        parsed.events.into_iter().map(|event| core::Event {
            ts_ns: event.timestamp_ns, thread: event.thread_id.to_string(),
            kind: match event.event {
                parser::EventKind::ThreadStart => core::EventKind::ThreadStart,
                parser::EventKind::ThreadEnd => core::EventKind::ThreadEnd,
                parser::EventKind::Acquire => core::EventKind::Acquire,
                parser::EventKind::Release => core::EventKind::Release,
                parser::EventKind::Runnable | parser::EventKind::Scheduled => core::EventKind::Runnable,
                parser::EventKind::Blocked => core::EventKind::Blocked,
            },
        }).collect()
    };
    if events.len() > max_events { return Err(format!("event count exceeds max_events ({max_events})")); }
    println!("{}", serde_json::to_string(&core::analyze(&events)).map_err(|e| e.to_string())?);
    Ok(())
}

fn value<T: std::str::FromStr>(args: &mut impl Iterator<Item=String>, option: &str) -> Result<T, String> {
    args.next().ok_or_else(|| format!("missing value for {option}"))?.parse().map_err(|_| format!("invalid value for {option}"))
}
