use cbor_inspector::{inspect, Limits};
use std::io::{self, BufRead, Read};
fn limits(args: &[String]) -> Result<(Limits, bool), String> {
    let mut l = Limits::default();
    let mut jsonl = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--jsonl" => jsonl = true,
            "--max-bytes" | "--max-depth" | "--max-collection" | "--max-items" => {
                let name = args[i].clone();
                i += 1;
                let n = args
                    .get(i)
                    .ok_or_else(|| format!("missing value for {name}"))?
                    .parse::<usize>()
                    .map_err(|_| format!("invalid value for {name}"))?;
                match name.as_str() {
                    "--max-bytes" => l.max_bytes = n,
                    "--max-depth" => l.max_depth = n,
                    "--max-collection" => l.max_collection_len = n,
                    _ => l.max_items = n,
                }
            }
            x => return Err(format!("unexpected argument {x}")),
        }
        i += 1
    }
    Ok((l, jsonl))
}
fn one(data: &[u8], l: Limits) -> serde_json::Value {
    match inspect(data, l) {
        Ok(r) => {
            let mut v = serde_json::to_value(r).unwrap();
            if let Some(obj) = v.as_object_mut() {
                obj.insert("ok".into(), true.into());
                if data.len() > obj["bytes_read"].as_u64().unwrap_or(0) as usize {
                    obj.insert(
                        "trailing_bytes".into(),
                        (data.len() - obj["bytes_read"].as_u64().unwrap_or(0) as usize).into(),
                    );
                }
            }
            v
        }
        Err(e) => serde_json::json!({"ok":false,"error":e.to_string()}),
    }
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (l, batch) = match limits(&args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    };
    let mut bytes = Vec::new();
    if io::stdin().read_to_end(&mut bytes).is_err() {
        std::process::exit(1)
    }
    if batch {
        let input = io::BufReader::new(bytes.as_slice());
        for line in input.lines() {
            let Ok(line) = line else { continue };
            if line.trim().is_empty() {
                continue;
            }
            let out = match serde_json::from_str::<serde_json::Value>(&line) {
                Ok(v) => {
                    let hex = v.get("hex").and_then(|x| x.as_str()).unwrap_or("");
                    match decode_hex(hex) {
                        Ok(b) => one(&b, l),
                        Err(e) => serde_json::json!({"ok":false,"error":e}),
                    }
                }
                Err(e) => serde_json::json!({"ok":false,"error":e.to_string()}),
            };
            println!("{}", out)
        }
    } else {
        let out = one(&bytes, l);
        println!("{}", out);
        if !out["ok"].as_bool().unwrap_or(false) {
            std::process::exit(1)
        }
    }
}
fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("hex input must have even length".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex input".into()))
        .collect()
}
