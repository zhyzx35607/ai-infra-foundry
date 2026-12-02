use protobuf_wire_auditor::{inspect, Error, Limits};
use std::fs::File;
use std::io::{self, Read};

fn hex(input: &str) -> Result<Vec<u8>, String> {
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
fn run() -> Result<(), i32> {
    let mut limits = Limits::default();
    let mut is_hex = false;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input_path = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hex" => is_hex = true,
            flag @ ("--max-bytes"
            | "--max-depth"
            | "--max-fields"
            | "--max-payload-bytes"
            | "--max-preview") => {
                i += 1;
                let n = args
                    .get(i)
                    .ok_or_else(|| {
                        eprintln!("missing value for {flag}");
                        2
                    })?
                    .parse::<usize>()
                    .map_err(|_| {
                        eprintln!("invalid value for {flag}");
                        2
                    })?;
                match flag {
                    "--max-bytes" => limits.max_bytes = n,
                    "--max-depth" => limits.max_depth = n,
                    "--max-fields" => limits.max_fields = n,
                    "--max-payload-bytes" => limits.max_payload_bytes = n,
                    _ => limits.max_preview_bytes = n,
                }
            }
            "--input" => {
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            eprintln!("missing path for --input");
                            2
                        })?
                        .clone(),
                );
            }
            _ => {
                eprintln!("usage: protobuf-wire-auditor [--input FILE] [--hex] [--max-bytes N] [--max-depth N] [--max-fields N] [--max-payload-bytes N] [--max-preview N]");
                return Err(2);
            }
        }
        i += 1;
    }
    // Read one byte beyond the cap so oversized stdin is rejected without unbounded allocation.
    let read_cap = limits.max_bytes.saturating_add(1);
    let mut input = Vec::with_capacity(read_cap.min(64 * 1024));
    let reader: Box<dyn Read> = match input_path {
        Some(path) => Box::new(File::open(path).map_err(|e| {
            eprintln!("input: {e}");
            1
        })?),
        None => Box::new(io::stdin()),
    };
    reader
        .take(read_cap as u64)
        .read_to_end(&mut input)
        .map_err(|e| {
            eprintln!("stdin: {e}");
            1
        })?;
    if input.len() > limits.max_bytes {
        print_error(Error {
            kind: "byte_limit".into(),
            offset: limits.max_bytes,
            message: "input exceeds configured byte limit".into(),
        });
        return Err(1);
    }
    let data = if is_hex {
        hex(std::str::from_utf8(&input).unwrap_or("")).map_err(|e| {
            print_error(Error {
                kind: "invalid_hex".into(),
                offset: 0,
                message: e,
            });
            1
        })?
    } else {
        input
    };
    match inspect(&data, limits) {
        Ok(result) => {
            let output = serde_json::to_string(&serde_json::json!({"ok":true,"fields":result.fields,"bytes_read":result.bytes_read})).expect("JSON serialization");
            println!("{output}");
            Ok(())
        }
        Err(error) => {
            print_error(error);
            Err(1)
        }
    }
}
fn print_error(error: Error) {
    println!(
        "{}",
        serde_json::json!({"ok":false,"error":{"kind":error.kind,"offset":error.offset,"message":error.message}})
    );
}
fn main() {
    if let Err(code) = run() {
        std::process::exit(code);
    }
}
