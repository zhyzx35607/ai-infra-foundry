use multipart_upload_reconciler::{reconcile, Manifest, RemoteUpload};
use serde::Deserialize;
use std::{env, fs::File, io::{self, BufRead, BufReader, Read, Write}};

const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_LISTING_RECORDS: usize = 100_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input { manifest: Manifest, remote: Vec<RemoteUpload>, stale_before: u64 }

fn main() {
    if let Err(e) = run() { eprintln!("multipart-reconcile: {e}"); std::process::exit(2); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args().nth(1).ok_or("usage: multipart-reconcile INPUT.jsonl (use - for stdin)")?;
    if env::args().len() != 2 { return Err("unexpected arguments".into()); }
    let reader: Box<dyn Read> = if path == "-" { Box::new(io::stdin()) } else { Box::new(File::open(path)?) };
    let mut reader = BufReader::new(reader);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut line_no = 0;
    loop {
        let mut line = Vec::new();
        let count = reader.by_ref().take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line)?;
        if count == 0 { break; }
        line_no += 1;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {line_no} exceeds {MAX_LINE_BYTES} bytes").into()); }
        if line.iter().all(u8::is_ascii_whitespace) { continue; }
        let input: Input = serde_json::from_slice(&line).map_err(|e| format!("line {line_no}: {e}"))?;
        if input.remote.len() > MAX_LISTING_RECORDS { return Err(format!("line {line_no}: remote listing exceeds {MAX_LISTING_RECORDS} uploads").into()); }
        let plan = reconcile(&input.manifest, &input.remote, input.stale_before).map_err(|e| format!("line {line_no}: {e}"))?;
        writeln!(out, "{}", serde_json::json!({"type":"dry_run_plan","line":line_no,"actions":plan.actions,"conflicts":plan.conflicts,"orphaned_uploads":plan.orphaned_uploads}))?;
    }
    Ok(())
}
