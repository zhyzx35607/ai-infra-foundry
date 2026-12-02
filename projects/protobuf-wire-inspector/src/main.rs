use protobuf_wire_inspector::{
    annotate, compare_schemas, inspect, Descriptor, InspectError, Limits,
};
use std::io::Read;

fn bytes_from_json(value: &serde_json::Value) -> Result<Vec<u8>, String> {
    if let Some(hex) = value.get("hex").and_then(|v| v.as_str()) {
        let digits: String = hex
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && *c != '_')
            .collect();
        if !digits.len().is_multiple_of(2) {
            return Err("hex input must contain an even number of digits".into());
        }
        return (0..digits.len())
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(&digits[i..i + 2], 16)
                    .map_err(|_| format!("invalid hex byte at digit {i}"))
            })
            .collect();
    }
    value
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "expected hex string or byte array field 'data'".to_string())?
        .iter()
        .map(|v| {
            v.as_u64()
                .filter(|n| *n <= 255)
                .map(|n| n as u8)
                .ok_or_else(|| "data entries must be bytes in 0..=255".to_string())
        })
        .collect()
}

fn error_json(error: InspectError) -> serde_json::Value {
    serde_json::json!({"ok":false,"error":{"kind":error.kind,"offset":error.offset,"message":error.message}})
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "fixtures") {
        let fixtures = serde_json::json!({"nested":{"hex":"0a0408011002"},"packed":{"hex":"1a03010203"},"unknown":{"hex":"a00609"},"truncated_varint":{"hex":"0880"},"invalid_wire_type":{"hex":"0e"},"depth_limit":{"hex":"0a040a020a00"}});
        println!("{fixtures}");
        return;
    }
    if args.first().is_some_and(|arg| arg == "diff") {
        if args.len() != 3 {
            eprintln!("usage: protobuf-wire-inspector diff OLD.json NEW.json");
            std::process::exit(2);
        }
        let old: Descriptor = match std::fs::read(&args[1])
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            Some(v) => v,
            None => {
                eprintln!("invalid old descriptor JSON");
                std::process::exit(2);
            }
        };
        let new: Descriptor = match std::fs::read(&args[2])
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            Some(v) => v,
            None => {
                eprintln!("invalid new descriptor JSON");
                std::process::exit(2);
            }
        };
        println!(
            "{}",
            serde_json::json!({"ok":true,"changes":compare_schemas(&old, &new)})
        );
        return;
    }
    let mut limits = Limits::default();
    let mut hex = false;
    let mut schema = None;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hex" => hex = true,
            "--recursive" => limits.recursive = true,
            "--schema" => {
                i += 1;
                schema = args.get(i).cloned();
            }
            "--max-bytes" | "--max-depth" | "--max-fields" | "--max-payload" => {
                let flag = args[i].as_str();
                i += 1;
                let Some(raw) = args.get(i) else {
                    eprintln!("missing value for {flag}");
                    std::process::exit(2);
                };
                let Ok(n) = raw.parse::<usize>() else {
                    eprintln!("invalid value for {flag}");
                    std::process::exit(2);
                };
                match flag {
                    "--max-bytes" => limits.max_input_bytes = n,
                    "--max-depth" => limits.max_depth = n,
                    "--max-fields" => limits.max_fields = n,
                    _ => limits.max_payload_bytes = n,
                }
            }
            arg if !arg.starts_with('-') && file.is_none() => file = Some(arg.to_owned()),
            other => {
                eprintln!("unexpected argument {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let mut raw = Vec::new();
    let read = if let Some(path) = file {
        std::fs::File::open(path).and_then(|mut f| f.read_to_end(&mut raw))
    } else {
        std::io::stdin().read_to_end(&mut raw)
    };
    if let Err(error) = read {
        eprintln!("input: {error}");
        std::process::exit(1);
    }
    let data = if hex {
        std::str::from_utf8(&raw)
            .map_err(|e| e.to_string())
            .and_then(|s| bytes_from_json(&serde_json::json!({"hex":s})))
    } else {
        Ok(raw)
    };
    let result = match data {
        Err(message) => {
            serde_json::json!({"ok":false,"error":{"kind":"invalid_input","offset":0,"message":message}})
        }
        Ok(data) => match inspect(&data, limits) {
            Err(error) => error_json(error),
            Ok(mut result) => {
                if let Some(path) = schema {
                    let descriptor: Result<Descriptor, _> = std::fs::read(path)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                        .ok_or("invalid descriptor JSON");
                    match descriptor {
                        Ok(descriptor) => annotate(&mut result.fields, &descriptor),
                        Err(message) => {
                            eprintln!("{message}");
                            std::process::exit(2);
                        }
                    }
                }
                serde_json::json!({"ok":true,"fields":result.fields,"diagnostics":result.diagnostics,"bytes_read":result.bytes_read})
            }
        },
    };
    println!("{result}");
    if !result["ok"].as_bool().unwrap_or(false) {
        let kind = result["error"]["kind"].as_str().unwrap_or("");
        std::process::exit(if kind.ends_with("_limit") { 3 } else { 1 });
    }
}
