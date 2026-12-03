use protobuf_wire_auditor::{inspect, Error, Limits};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{self, Read};

fn structural_fields(fields: &[protobuf_wire_auditor::Field]) -> Vec<Value> {
    fields.iter().map(|field| {
        let value = match &field.value {
            protobuf_wire_auditor::Value::Varint { value, span } => json!({"kind":"varint","value":value,"span":span}),
            protobuf_wire_auditor::Value::Fixed32 { span } => json!({"kind":"fixed32","span":span}),
            protobuf_wire_auditor::Value::Fixed64 { span } => json!({"kind":"fixed64","span":span}),
            protobuf_wire_auditor::Value::Bytes { length, span, fields, .. } => json!({
                "kind":"bytes", "length":length, "span":span,
                "fields":fields.as_deref().map(structural_fields)
            }),
            protobuf_wire_auditor::Value::Group { fields, end_tag } => json!({
                "kind":"group", "fields":structural_fields(fields), "end_tag":end_tag
            }),
        };
        json!({"number":field.number,"wire_type":field.wire_type,"tag_span":field.tag_span,"value":value,"span":field.span})
    }).collect()
}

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "audit") {
        return run_audit(&args);
    }
    if args.first().is_some_and(|arg| arg == "compare") {
        return run_compare(&args);
    }
    let mut limits = Limits::default();
    let mut is_hex = false;
    let mut input_path = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hex" => is_hex = true,
            flag @ ("--max-bytes" | "--max-depth" | "--max-fields" | "--max-payload-bytes") => {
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
                    _ => limits.max_payload_bytes = n,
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
                eprintln!("usage: protobuf-wire-auditor [--input FILE] [--hex] [--max-bytes N] [--max-depth N] [--max-fields N] [--max-payload-bytes N]");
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
            let output = serde_json::to_string(&json!({"ok":true,"fields":structural_fields(&result.fields),"bytes_read":result.bytes_read})).expect("JSON serialization");
            println!("{output}");
            Ok(())
        }
        Err(error) => {
            print_error(error);
            Err(1)
        }
    }
}
fn run_audit(args: &[String]) -> Result<(), i32> {
    if args.len() != 6 || args[2] != "--message" || args[4] != "--input" {
        eprintln!(
            "usage: protobuf-wire-auditor audit DESCRIPTOR --message FQ_MESSAGE --input WIRE_FILE"
        );
        return Err(2);
    }
    let descriptor_bytes = read_limited(&args[1], protobuf_wire_auditor::compat::MAX_INPUT_BYTES)?;
    let descriptor =
        protobuf_wire_auditor::compat::parse_descriptor(&descriptor_bytes).map_err(|e| {
            eprintln!("descriptor: {e}");
            2
        })?;
    let wire = read_limited(&args[5], Limits::default().max_bytes)?;
    let inspected = inspect(&wire, Limits::default()).map_err(|e| {
        print_error(e);
        1
    })?;
    let report =
        protobuf_wire_auditor::compat::audit_wire(&descriptor, &args[3], &inspected.fields)
            .map_err(|e| {
                eprintln!("audit: {e}");
                2
            })?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serialization")
    );
    Ok(())
}
fn read_limited(path: &str, limit: usize) -> Result<Vec<u8>, i32> {
    let file = File::open(path).map_err(|e| {
        eprintln!("{path}: {e}");
        2
    })?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            eprintln!("{path}: {e}");
            2
        })?;
    if bytes.len() > limit {
        eprintln!("resource limit: {path} exceeds {limit} bytes");
        return Err(2);
    }
    Ok(bytes)
}
fn run_compare(args: &[String]) -> Result<(), i32> {
    let mut baseline = None;
    let mut candidate = None;
    let mut fail_on_breaking = true;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--candidate" => {
                index += 1;
                candidate = args.get(index).cloned();
            }
            "--fail-on-breaking" => fail_on_breaking = true,
            "--allow-breaking" => fail_on_breaking = false,
            value if baseline.is_none() => baseline = Some(value.to_owned()),
            _ => {
                eprintln!("usage: protobuf-wire-auditor compare BASELINE --candidate CANDIDATE [--allow-breaking]");
                return Err(2);
            }
        }
        index += 1;
    }
    let (Some(baseline), Some(candidate)) = (baseline, candidate) else {
        eprintln!("usage: protobuf-wire-auditor compare BASELINE --candidate CANDIDATE [--allow-breaking]");
        return Err(2);
    };
    let read = |path: &str| -> Result<Vec<u8>, i32> {
        let file = File::open(path).map_err(|e| {
            eprintln!("{path}: {e}");
            2
        })?;
        let mut bytes = Vec::new();
        file.take((protobuf_wire_auditor::compat::MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| {
                eprintln!("{path}: {e}");
                2
            })?;
        if bytes.len() > protobuf_wire_auditor::compat::MAX_INPUT_BYTES {
            eprintln!(
                "resource limit: {path} exceeds {} bytes",
                protobuf_wire_auditor::compat::MAX_INPUT_BYTES
            );
            return Err(2);
        }
        Ok(bytes)
    };
    let old = protobuf_wire_auditor::compat::parse_descriptor(&read(&baseline)?).map_err(|e| {
        eprintln!("baseline: {e}");
        2
    })?;
    let new = protobuf_wire_auditor::compat::parse_descriptor(&read(&candidate)?).map_err(|e| {
        eprintln!("candidate: {e}");
        2
    })?;
    let report = protobuf_wire_auditor::compat::report(&old, &new);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serialization")
    );
    if fail_on_breaking && (!report.old_to_new.compatible || !report.new_to_old.compatible) {
        Err(1)
    } else {
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_projection_keeps_structure_and_omits_payload_bytes() {
        let result = inspect(
            &[10, 4, 0xde, 0xad, 0xbe, 0xef, 17, 1, 2, 3, 4, 5, 6, 7, 8],
            Limits::default(),
        )
        .unwrap();
        let output =
            serde_json::to_string(&json!({"fields":structural_fields(&result.fields)})).unwrap();
        assert!(output.contains("\"length\":4"));
        assert!(output.contains("\"wire_type\":2"));
        assert!(output.contains("\"span\""));
        assert!(!output.contains("deadbeef"));
        assert!(!output.contains("0102030405060708"));
    }

    #[test]
    fn json_output_is_deterministic_and_reports_precise_spans() {
        let input = [10, 2, 8, 7, 17, 1, 2, 3, 4, 5, 6, 7, 8];
        let result = inspect(&input, Limits::default()).unwrap();
        let output = serde_json::to_string(&json!({
            "ok": true,
            "fields": structural_fields(&result.fields),
            "bytes_read": result.bytes_read
        }))
        .unwrap();
        assert_eq!(
            output,
            serde_json::to_string(&json!({
                "ok": true,
                "fields": structural_fields(&result.fields),
                "bytes_read": result.bytes_read
            }))
            .unwrap()
        );
        assert!(output.contains("\"end\":4,\"start\":0"));
        assert!(output.contains("\"end\":13,\"start\":4"));
        assert!(!output.contains("0807"));
    }

    #[test]
    fn length_limit_rejection_serializes_structured_diagnostic() {
        let error = inspect(
            &[10, 3, 1, 2, 3],
            Limits {
                max_payload_bytes: 2,
                ..Limits::default()
            },
        )
        .unwrap_err();
        let output = serde_json::to_string(&json!({"ok":false,"error":error})).unwrap();
        assert!(output.contains("\"kind\":\"payload_limit\""));
        assert!(output.contains("\"offset\":1"));
    }
}
