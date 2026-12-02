use fragment_reassembly_core::{Config, Fragment, MessageId, Outcome, OverlapPolicy, Reassembler};
use serde::Deserialize;
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Write},
};

#[derive(Deserialize)]
struct Input {
    id: String,
    offset: u64,
    total_len: u64,
    data_hex: String,
    now_ms: u64,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("fragment-replay: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or("usage: fragment-replay INPUT.jsonl [--max-message-bytes N] [--max-incomplete N] [--max-retained-bytes N] [--ttl-ms N] [--overlap reject-any|reject-conflicting|first-seen]")?;
    let mut config = Config::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-message-bytes" => {
                config.max_message_bytes = args.next().ok_or("missing limit")?.parse()?
            }
            "--max-incomplete" => {
                config.max_incomplete_messages = args.next().ok_or("missing limit")?.parse()?
            }
            "--max-retained-bytes" => {
                config.max_retained_bytes = args.next().ok_or("missing limit")?.parse()?
            }
            "--ttl-ms" => config.ttl_ms = args.next().ok_or("missing ttl")?.parse()?,
            "--overlap" => {
                config.overlap_policy = match args.next().as_deref() {
                    Some("reject-any") => OverlapPolicy::RejectAny,
                    Some("reject-conflicting") => OverlapPolicy::RejectConflicting,
                    Some("first-seen") => OverlapPolicy::FirstSeen,
                    _ => return Err("invalid overlap policy".into()),
                }
            }
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    let file = BufReader::new(File::open(path)?);
    let mut reassembler = Reassembler::new(config);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for (line_no, line) in file.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let input: Input =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        let data = decode_hex(&input.data_hex).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        let outcome = reassembler.push(Fragment {
            id: MessageId(input.id),
            offset: input.offset,
            total_len: input.total_len,
            data,
            now_ms: input.now_ms,
        });
        let diagnostics = reassembler.take_diagnostics();
        for diagnostic in diagnostics {
            writeln!(out, "{}", serde_json::to_string(&diagnostic)?)?;
        }
        if let Outcome::Complete(bytes) = outcome {
            // The structured completion diagnostic carries the identity and exact
            // byte count; this line carries the payload itself.
            writeln!(
                out,
                "{}",
                serde_json::to_string(
                    &serde_json::json!({"type":"message_bytes","bytes_hex":encode_hex(&bytes)})
                )?
            )?;
        }
        let stats = reassembler.stats();
        writeln!(
            out,
            "{}",
            serde_json::to_string(
                &serde_json::json!({"type":"stats","incomplete_messages":stats.incomplete_messages,"retained_bytes":stats.retained_bytes,"completed_messages":stats.completed_messages,"rejected_fragments":stats.rejected_fragments,"expirations":stats.expirations,"evictions":stats.evictions,"resource_limit_events":stats.resource_limit_events})
            )?
        )?;
    }
    reassembler.expire(u64::MAX);
    for diagnostic in reassembler.take_diagnostics() {
        writeln!(out, "{}", serde_json::to_string(&diagnostic)?)?;
    }
    Ok(())
}

fn decode_hex(s: &str) -> Result<Vec<u8>, &'static str> {
    if !s.len().is_multiple_of(2) {
        return Err("hex payload must have even length");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex payload"))
        .collect()
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
