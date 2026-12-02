use std::io::{self, BufRead, Write};
use untrusted_content_boundary::{
    annotate_jsonl_line, inspect_jsonl_line, AnnotatedMessage, DEFAULT_MAX_BYTES, DEFAULT_MAX_DEPTH,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("boundary: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let mut failed = false;
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        let output = match command.as_str() {
            "annotate" => {
                let annotated: AnnotatedMessage = annotate_jsonl_line(&line, DEFAULT_MAX_BYTES)?;
                failed |= !annotated.findings.is_empty();
                serde_json::to_value(annotated)?
            }
            "inspect" | "validate" => {
                let (id, document, findings) =
                    inspect_jsonl_line(&line, DEFAULT_MAX_BYTES, DEFAULT_MAX_DEPTH)?;
                failed |= !findings.is_empty();
                let mut value = serde_json::json!({ "document": document, "findings": findings });
                if let Some(id) = id {
                    value["id"] = serde_json::Value::String(id);
                }
                value
            }
            _ => return Err("usage: boundary <annotate|inspect|validate> < input.jsonl".into()),
        };
        serde_json::to_writer(&mut stdout, &output)?;
        stdout.write_all(b"\n")?;
    }
    stdout.flush()?;
    if failed {
        std::process::exit(1);
    }
    Ok(())
}
