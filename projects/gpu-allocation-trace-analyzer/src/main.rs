use gpu_allocation_trace_analyzer::{analyze, parse, Config};
use std::io::{self, Read, Write};

fn run() -> Result<(), String> {
    let mut input = Vec::new();
    io::stdin()
        .take(128 * 1024 * 1024)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() >= 128 * 1024 * 1024 {
        return Err("input exceeds 128 MiB".into());
    }
    let text = std::str::from_utf8(&input).map_err(|e| format!("input is not UTF-8: {e}"))?;
    let summary = if text.trim_start().starts_with('{')
        && serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .is_some_and(|value| value.get("events").is_some())
    {
        #[derive(serde::Deserialize)]
        struct Request {
            #[serde(default)]
            config: Config,
            events: Vec<gpu_allocation_trace_analyzer::Event>,
        }
        let request: Request = serde_json::from_str(text).map_err(|e| format!("request: {e}"))?;
        analyze(&request.events, request.config)?
    } else {
        let events = parse(text.as_bytes())?;
        analyze(&events, Config::default())?
    };
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    serde_json::to_writer(&mut output, &summary).map_err(|e| e.to_string())?;
    writeln!(output).map_err(|e| e.to_string())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
