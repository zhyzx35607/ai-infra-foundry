use json_token_index::{Limits, PathSegment, TokenIndex};
use serde_json::{json, Value};
use std::io::{self, BufRead};

fn parse_args() -> Result<Limits, String> {
    let mut limits = Limits::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?
            .parse::<usize>()
            .map_err(|_| format!("invalid value for {arg}"))?;
        match arg.as_str() {
            "--max-bytes" => limits.max_input_bytes = value,
            "--max-tokens" => limits.max_tokens = value,
            "--max-depth" => limits.max_depth = value,
            "--max-string-bytes" => limits.max_string_bytes = value,
            _ => return Err(format!("unexpected argument {arg}")),
        }
    }
    Ok(limits)
}

fn one(record: Value, limits: Limits) -> Value {
    let Some(source) = record.get("json").and_then(Value::as_str) else {
        return json!({"ok": false, "error": "record field 'json' must be a string"});
    };
    let bytes = source.as_bytes();
    let index = match TokenIndex::parse(bytes, limits) {
        Ok(index) => index,
        Err(error) => return json!({"ok": false, "error": error.to_string()}),
    };

    let mut queries = Vec::new();
    if let Some(requests) = record.get("queries") {
        let Some(requests) = requests.as_array() else {
            return json!({"ok": false, "error": "record field 'queries' must be an array"});
        };
        for request in requests {
            let Some(path) = request.get("path").and_then(Value::as_array) else {
                queries.push(json!({"ok": false, "error": "query field 'path' must be an array"}));
                continue;
            };
            let mut segments = Vec::with_capacity(path.len());
            let mut valid = true;
            for segment in path {
                if let Some(key) = segment.as_str() {
                    segments.push(PathSegment::Key(key.to_owned()));
                } else if let Some(index) = segment.as_u64().and_then(|v| usize::try_from(v).ok()) {
                    segments.push(PathSegment::Index(index));
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid {
                queries.push(json!({"ok": false, "error": "path segments must be strings or nonnegative integers"}));
                continue;
            }
            match index.lookup(bytes, &segments) {
                Some(token) => match serde_json::from_slice::<Value>(&bytes[token.start..token.end]) {
                    Ok(value) => queries.push(json!({"ok": true, "value": value, "start": token.start, "end": token.end})),
                    Err(error) => queries.push(json!({"ok": false, "error": format!("invalid indexed token span: {error}")})),
                },
                None => queries.push(json!({"ok": false, "error": "path not found"})),
            }
        }
    }
    let token_count = index.tokens().len();
    json!({
        "ok": true,
        "token_count": token_count,
        "retained_token_bytes": index.retained_metadata_bytes(),
        "queries": queries,
    })
}

fn main() {
    let limits = match parse_args() {
        Ok(limits) => limits,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("failed to read JSONL input: {error}");
                std::process::exit(1);
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let result = match serde_json::from_str::<Value>(&line) {
            Ok(record) => one(record, limits),
            Err(error) => json!({"ok": false, "error": format!("invalid JSONL record: {error}")}),
        };
        println!("{result}");
    }
}
