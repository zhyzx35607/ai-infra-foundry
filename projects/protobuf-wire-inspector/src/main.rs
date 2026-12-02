use protobuf_wire_inspector::{inspect, InspectError, Limits};
use std::io::{self, BufRead, Read};

fn parse_args(args: &[String]) -> Result<(Limits, bool, bool, Option<String>), String> {
    let mut limits = Limits::default();
    let (mut jsonl, mut hex, mut file) = (false, false, None);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--jsonl" => jsonl = true,
            "--hex" => hex = true,
            "--recursive" => limits.recursive = true,
            value if !value.starts_with('-') && file.is_none() => file = Some(value.to_owned()),
            flag @ ("--max-bytes" | "--max-depth" | "--max-fields" | "--max-payload") => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| format!("missing value for {flag}"))?
                    .parse::<usize>()
                    .map_err(|_| format!("invalid value for {flag}"))?;
                match flag {
                    "--max-bytes" => limits.max_input_bytes = value,
                    "--max-depth" => limits.max_depth = value,
                    "--max-fields" => limits.max_fields = value,
                    _ => limits.max_payload_bytes = value,
                }
            }
            other => return Err(format!("unexpected argument {other}")),
        }
        i += 1;
    }
    Ok((limits, jsonl, hex, file))
}

fn decode_hex(input: &str) -> Result<Vec<u8>, String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '_')
        .collect();
    if !digits.len().is_multiple_of(2) {
        return Err("hex input must contain an even number of digits".into());
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&digits[i..i + 2], 16)
                .map_err(|_| format!("invalid hex byte at digit {i}"))
        })
        .collect()
}

fn output(data: &[u8], limits: Limits) -> serde_json::Value {
    match inspect(data, limits) {
        Ok(result) => {
            serde_json::json!({"ok": true, "fields": result.fields, "diagnostics": result.diagnostics, "bytes_read": result.bytes_read})
        }
        Err(error) => error_json(error),
    }
}

fn error_json(error: InspectError) -> serde_json::Value {
    serde_json::json!({"ok": false, "error": {"kind": error.kind, "offset": error.offset, "message": error.message}})
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (limits, jsonl, hex, file) = match parse_args(&args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let mut input = Vec::new();
    let read = if let Some(path) = file {
        std::fs::File::open(path).and_then(|mut f| f.read_to_end(&mut input))
    } else {
        io::stdin().read_to_end(&mut input)
    };
    if let Err(e) = read {
        eprintln!("stdin: {e}");
        std::process::exit(1);
    }
    if jsonl {
        for (line_no, line) in io::BufReader::new(input.as_slice()).lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(e) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok":false,"error":{"kind":"input_error","offset":line_no,"message":e.to_string()}})
                    );
                    continue;
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let result = match serde_json::from_str::<serde_json::Value>(&line) {
                Ok(record) => {
                    let encoded = if hex {
                        record
                            .get("hex")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| {
                                "JSONL hex record requires string field 'hex'".to_string()
                            })
                            .and_then(decode_hex)
                    } else {
                        record
                            .get("data")
                            .and_then(|v| v.as_array())
                            .ok_or_else(|| {
                                "JSONL binary record requires byte array field 'data'".to_string()
                            })
                            .and_then(|xs| {
                                xs.iter()
                                    .map(|v| {
                                        v.as_u64()
                                            .filter(|n| *n <= 255)
                                            .map(|n| n as u8)
                                            .ok_or_else(|| {
                                                "data entries must be bytes in 0..=255".to_string()
                                            })
                                    })
                                    .collect()
                            })
                    };
                    match encoded {
                        Ok(bytes) => output(&bytes, limits),
                        Err(e) => {
                            serde_json::json!({"ok":false,"error":{"kind":"invalid_input","offset":0,"message":e}})
                        }
                    }
                }
                Err(e) => {
                    serde_json::json!({"ok":false,"error":{"kind":"invalid_json","offset":0,"message":e.to_string()}})
                }
            };
            println!("{result}");
        }
    } else {
        let decoded = if hex {
            decode_hex(std::str::from_utf8(&input).unwrap_or(""))
        } else {
            Ok(input)
        };
        let result = match decoded {
            Ok(bytes) => output(&bytes, limits),
            Err(e) => {
                serde_json::json!({"ok":false,"error":{"kind":"invalid_hex","offset":0,"message":e}})
            }
        };
        println!("{result}");
        if !result["ok"].as_bool().unwrap_or(false) {
            let kind = result["error"]["kind"].as_str().unwrap_or("");
            std::process::exit(if kind.ends_with("_limit") || kind == "nesting_limit" {
                3
            } else {
                1
            });
        }
    }
}
