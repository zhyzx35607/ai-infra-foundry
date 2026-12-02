use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs::File, io::{self, BufRead, BufReader, Read, Write}, path::Path};

const MAX_LINE: usize = 1 << 20;
const MAX_RECORDS: usize = 200_000;
const MAX_WINDOW_NS: u64 = 86_400_000_000_000;

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Span(Span),
    Exemplar(Exemplar),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Span {
    trace_id: String,
    span_id: String,
    start_time_unix_nano: u64,
    end_time_unix_nano: u64,
    #[serde(default)]
    name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Exemplar {
    timestamp_unix_nano: u64,
    value: f64,
    trace_id: String,
    span_id: String,
    #[serde(default)]
    trace_flags: Option<String>,
    #[serde(default)]
    window_ns: Option<u64>,
    #[serde(default)]
    metric: String,
}

#[derive(Serialize)]
struct Link {
    exemplar: Exemplar,
    classification: String,
    candidates: Vec<String>,
    evidence: String,
}

#[derive(Serialize)]
struct Report {
    summary: Summary,
    links: Vec<Link>,
}

#[derive(Serialize)]
struct Summary {
    spans: usize,
    exemplars: usize,
    linked: usize,
    ambiguous: usize,
    dangling: usize,
    malformed: usize,
}

fn normalize_id(value: &str, width: usize) -> Result<String, String> {
    let value = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")).unwrap_or(value);
    if value.len() != width || !value.bytes().all(|b| b.is_ascii_hexdigit()) || value.bytes().all(|b| b == b'0') {
        return Err(format!("expected non-zero {width}-digit hexadecimal identifier"));
    }
    Ok(value.to_ascii_lowercase())
}

fn build(spans: Vec<Span>, exemplars: Vec<Exemplar>, default_window: u64) -> Report {
    let mut index: BTreeMap<(String, String), Vec<Span>> = BTreeMap::new();
    for mut span in spans.iter().cloned() {
        if let (Ok(trace), Ok(id)) = (normalize_id(&span.trace_id, 32), normalize_id(&span.span_id, 16)) {
            span.trace_id = trace.clone(); span.span_id = id.clone();
            index.entry((trace, id)).or_default().push(span);
        }
    }
    let mut links = Vec::with_capacity(exemplars.len());
    for mut exemplar in exemplars {
        let mut classification = "malformed".to_owned();
        let mut candidates = Vec::new();
        let mut evidence = String::new();
        let ids = normalize_id(&exemplar.trace_id, 32).and_then(|trace| normalize_id(&exemplar.span_id, 16).map(|span| (trace, span)));
        let flag_ok = exemplar.trace_flags.as_ref().is_none_or(|f| f.len() == 2 && f.bytes().all(|b| b.is_ascii_hexdigit()));
        let window = exemplar.window_ns.unwrap_or(default_window);
        if let (Ok((trace, span)), true, true) = (ids, flag_ok, window <= MAX_WINDOW_NS) {
            exemplar.trace_id = trace.clone(); exemplar.span_id = span.clone();
            if let Some(found) = index.get(&(trace.clone(), span.clone())) {
                for (i, candidate) in found.iter().enumerate() {
                    let delta = exemplar.timestamp_unix_nano.abs_diff(candidate.start_time_unix_nano);
                    if candidate.start_time_unix_nano <= candidate.end_time_unix_nano
                        && exemplar.timestamp_unix_nano >= candidate.start_time_unix_nano.saturating_sub(window)
                        && exemplar.timestamp_unix_nano <= candidate.end_time_unix_nano.saturating_add(window) {
                        candidates.push(format!("{trace}/{span}#{i}"));
                    } else {
                        evidence = format!("timestamp_delta_ns={delta}; window_ns={window}; span=[{},{}]", candidate.start_time_unix_nano, candidate.end_time_unix_nano);
                    }
                }
                classification = match candidates.len() { 0 => "dangling", 1 => "linked", _ => "ambiguous" }.to_owned();
                if candidates.len() > 1 { evidence = format!("{} candidates fall within the timestamp window", candidates.len()); }
            } else { classification = "dangling".to_owned(); evidence = format!("no span has identity {trace}/{span}"); }
        } else { evidence = "invalid trace/span identifier, trace_flags, or window_ns".to_owned(); }
        links.push(Link { exemplar, classification, candidates, evidence });
    }
    links.sort_by(|a, b| (&a.exemplar.timestamp_unix_nano, &a.exemplar.metric, &a.exemplar.trace_id, &a.exemplar.span_id).cmp(&(&b.exemplar.timestamp_unix_nano, &b.exemplar.metric, &b.exemplar.trace_id, &b.exemplar.span_id)));
    let count = |kind: &str| links.iter().filter(|l| l.classification == kind).count();
    Report { summary: Summary { spans: spans.len(), exemplars: links.len(), linked: count("linked"), ambiguous: count("ambiguous"), dangling: count("dangling"), malformed: count("malformed") }, links }
}

fn read_input(path: &str) -> Result<(Vec<Span>, Vec<Exemplar>), String> {
    let input: Box<dyn Read> = if path == "-" { Box::new(io::stdin()) } else { Box::new(File::open(path).map_err(|e| e.to_string())?) };
    let mut reader = BufReader::new(input); let mut line = Vec::new(); let mut spans = Vec::new(); let mut exemplars = Vec::new(); let mut line_no = 0;
    loop {
        line.clear(); let n = reader.read_until(b'\n', &mut line).map_err(|e| e.to_string())?; if n == 0 { break; }
        line_no += 1;
        if line.len() > MAX_LINE { return Err(format!("line {line_no} exceeds {MAX_LINE} bytes")); }
        if line.iter().all(u8::is_ascii_whitespace) { continue; }
        match serde_json::from_slice(&line).map_err(|e| format!("line {line_no}: {e}"))? {
            Record::Span(span) => spans.push(span), Record::Exemplar(exemplar) => exemplars.push(exemplar),
        }
        if spans.len() + exemplars.len() > MAX_RECORDS { return Err(format!("input exceeds {MAX_RECORDS} records")); }
    }
    Ok((spans, exemplars))
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1); let mut input = "-".to_owned(); let mut output = None; let mut window = 1_000_000_000u64;
    while let Some(arg) = args.next() { match arg.as_str() {
        "--input" => input = args.next().ok_or("--input requires a path")?,
        "--output" => output = Some(args.next().ok_or("--output requires a path")?),
        "--window-ns" => window = args.next().ok_or("--window-ns requires an integer")?.parse().map_err(|_| "invalid --window-ns")?,
        "-h" | "--help" => { println!("otel-exemplar-linker [--input FILE|-] [--output FILE] [--window-ns N]\nReads bounded span/exemplar JSONL and emits deterministic link classifications."); return Ok(()); },
        _ => return Err(format!("unknown argument {arg}")),
    }}
    if window > MAX_WINDOW_NS { return Err(format!("--window-ns must be at most {MAX_WINDOW_NS}")); }
    let (spans, exemplars) = read_input(&input)?; let report = build(spans, exemplars, window);
    let mut bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?; bytes.push(b'\n');
    if let Some(path) = output { std::fs::write(Path::new(&path), &bytes).map_err(|e| e.to_string())?; }
    io::stdout().lock().write_all(&bytes).map_err(|e| e.to_string())?; Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); } }

#[cfg(test)]
mod tests {
    use super::*;
    const T: &str = "11111111111111111111111111111111";
    fn span(id: &str, start: u64, end: u64) -> Span { Span { trace_id: T.into(), span_id: id.into(), start_time_unix_nano: start, end_time_unix_nano: end, name: String::new() } }
    fn exemplar(id: &str, at: u64) -> Exemplar { Exemplar { timestamp_unix_nano: at, value: 2.5, trace_id: T.into(), span_id: id.into(), trace_flags: None, window_ns: Some(10), metric: "latency".into() } }
    #[test]
    fn classifies_links_missing_duplicates_malformed_and_window_edges() {
        let report = build(vec![span("0000000000000001", 100, 200), span("0000000000000002", 100, 200), span("0000000000000002", 100, 200)], vec![exemplar("0000000000000001", 90), exemplar("0000000000000001", 211), exemplar("0000000000000009", 100), exemplar("bad", 100), exemplar("0000000000000002", 150)], 10);
        assert_eq!((report.summary.linked, report.summary.dangling, report.summary.malformed, report.summary.ambiguous), (1, 2, 1, 1));
        assert_eq!(report.links[0].classification, "linked");
    }
    #[test]
    fn normalizes_case_and_optional_prefix() { assert_eq!(normalize_id("0XABCDEFABCDEFABCDEFABCDEFABCDEFAB", 32).unwrap(), "abcdefabcdefabcdefabcdefabcdefab"); }
}
