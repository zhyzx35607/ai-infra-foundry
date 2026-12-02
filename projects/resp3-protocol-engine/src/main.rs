use base64::Engine;
use resp3_protocol_engine::{Decoder, Limits, SessionAuditor};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Input {
    encoding: String,
    data: String,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    end: bool,
}
fn main() {
    let stdin = io::stdin();
    let mut decoder = Decoder::new(Limits::default());
    let mut auditor = SessionAuditor::default();
    for (line_no, line) in stdin.lock().lines().enumerate() {
        let output = match line {
            Err(e) => json!({"error": e.to_string()}),
            Ok(line) => match serde_json::from_str::<Input>(&line) {
                Err(e) => json!({"error": format!("line {}: {e}", line_no + 1)}),
                Ok(input) => match decode(&input) {
                    Err(e) => json!({"error": e}),
                    Ok(bytes) => match decoder.feed(&bytes) {
                        Err(e) => json!({"error": e.to_string()}),
                        Ok(values) => {
                            if let Some(direction) = input.direction.as_deref() {
                                for value in &values {
                                    if direction == "request" {
                                        auditor.observe_request(value.clone());
                                    } else if direction == "reply" {
                                        auditor.observe_reply(value.clone());
                                    }
                                }
                            }
                            if input.end {
                                if let Err(e) = decoder.finish() {
                                    auditor.diagnostics.push(resp3_protocol_engine::Diagnostic {
                                        kind: "malformed_frame".into(),
                                        message: e.to_string(),
                                    });
                                }
                                auditor.finish();
                            }
                            json!({"values": values, "diagnostics": auditor.diagnostics, "pushes": auditor.pushes})
                        }
                    },
                },
            },
        };
        println!("{}", output);
    }
}
fn decode(input: &Input) -> Result<Vec<u8>, String> {
    match input.encoding.as_str() {
        "hex" => {
            let s = input.data.trim();
            if !s.len().is_multiple_of(2) {
                return Err("hex data must have an even number of digits".into());
            }
            (0..s.len())
                .step_by(2)
                .map(|i| {
                    u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex data".into())
                })
                .collect()
        }
        "base64" => base64::engine::general_purpose::STANDARD
            .decode(&input.data)
            .map_err(|e| e.to_string()),
        _ => Err("encoding must be hex or base64".into()),
    }
}
