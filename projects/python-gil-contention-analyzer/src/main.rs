use python_gil_contention_analyzer::{core, generator, parser};
use std::{
    env,
    fs::File,
    io::{self, Read},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let (mut max_bytes, mut max_events, mut seed, mut count) =
        (16 * 1024 * 1024usize, 1_000_000usize, None, 100usize);
    let (mut window_start, mut window_end, mut path) = (None, None, None);
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-bytes" => max_bytes = value(&mut args, &arg)?,
            "--max-events" => max_events = value(&mut args, &arg)?,
            "--seed" => seed = Some(value(&mut args, &arg)?),
            "--count" => count = value(&mut args, &arg)?,
            "--from-ns" => window_start = Some(value(&mut args, &arg)?),
            "--to-ns" => window_end = Some(value(&mut args, &arg)?),
            "-" => path = Some(arg),
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if path.is_none() => path = Some(arg),
            _ => return Err("only one input path is allowed".into()),
        }
    }
    if window_start
        .zip(window_end)
        .is_some_and(|(start, end)| start > end)
    {
        return Err("--from-ns must be less than or equal to --to-ns".into());
    }
    let parsed = if let Some(seed) = seed {
        let lines = generator::generate(
            seed,
            3,
            u32::try_from(count).map_err(|_| "count too large")?,
        );
        let generated = lines.join("\n");
        if generated.len() > max_bytes {
            return Err(format!("generated trace exceeds max_bytes ({max_bytes})"));
        }
        parser::parse(generated.as_bytes(), max_bytes, max_events)?
    } else {
        let mut bytes = Vec::new();
        match path.as_deref() {
            Some("-") | None => io::stdin()
                .take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?,
            Some(name) => File::open(name)
                .map_err(|e| e.to_string())?
                .take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?,
        };
        parser::parse(bytes.as_slice(), max_bytes, max_events)?
    };
    let events: Vec<core::Event> = parsed
        .events
        .into_iter()
        .map(|event| core::Event {
            ts_ns: event.timestamp_ns,
            thread: event.thread_id.to_string(),
            kind: match event.event {
                parser::EventKind::ThreadStart => core::EventKind::ThreadStart,
                parser::EventKind::ThreadEnd => core::EventKind::ThreadEnd,
                parser::EventKind::Acquire => core::EventKind::Acquire,
                parser::EventKind::Release => core::EventKind::Release,
                parser::EventKind::Runnable => core::EventKind::Runnable,
                parser::EventKind::Scheduled => core::EventKind::Scheduled,
                parser::EventKind::Blocked => core::EventKind::Blocked,
            },
        })
        .collect();
    let mut report = core::analyze_window(&events, window_start, window_end);
    for diagnostic in parsed.diagnostics {
        report.diagnostics.push(core::Diagnostic {
            code: "input_diagnostic".into(),
            timestamp_ns: 0,
            thread: None,
            detail: diagnostic,
        });
    }
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn value<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<T, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {option}"))?
        .parse()
        .map_err(|_| format!("invalid value for {option}"))
}
