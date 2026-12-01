use model_router::{parse_jsonl, Endpoint, Modality, Record, Request, Snapshot, Weights};
use std::io::{self, BufRead, Write};

enum Command {
    Replay(Option<String>),
    Generate(usize),
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = match args.next().as_deref() {
        Some("generate") => {
            let mut count = 16;
            while let Some(arg) = args.next() {
                if arg == "--count" || arg == "-c" {
                    count = args.next().ok_or("--count needs a value")?.parse()?;
                } else {
                    return Err(format!("unknown argument {arg}").into());
                }
            }
            Command::Generate(count)
        }
        Some("replay") => {
            let mut input = None;
            while let Some(arg) = args.next() {
                if arg == "--input" || arg == "-i" {
                    input = Some(args.next().ok_or("--input needs a path")?);
                } else {
                    return Err(format!("unknown argument {arg}").into());
                }
            }
            Command::Replay(input)
        }
        _ => {
            return Err("usage: model-router <generate [--count N] | replay [--input PATH]>".into())
        }
    };
    match command {
        Command::Generate(count) => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            writeln!(
                out,
                "{}",
                serde_json::to_string(&Record::Snapshot {
                    snapshot: synthetic_snapshot()
                })?
            )?;
            for request in synthetic_requests(count) {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string(&Record::Request { request })?
                )?;
            }
        }
        Command::Replay(input) => {
            let source = match input {
                Some(path) => std::fs::read_to_string(path)?,
                None => {
                    let stdin = io::stdin();
                    let mut text = String::new();
                    for line in stdin.lock().lines() {
                        text.push_str(&line?);
                        text.push('\n');
                    }
                    text
                }
            };
            let (decisions, summary) = parse_jsonl(&source).map_err(io::Error::other)?;
            let stdout = io::stdout();
            let mut out = stdout.lock();
            for decision in decisions {
                writeln!(out, "{}", serde_json::to_string(&decision)?)?;
            }
            writeln!(
                out,
                "{}",
                serde_json::json!({"type":"summary","summary":summary})
            )?;
        }
    }
    Ok(())
}

fn synthetic_snapshot() -> Snapshot {
    let text = vec![Modality::Text];
    Snapshot {
        schema_version: 1,
        endpoints: vec![
            Endpoint {
                name: "economy".into(),
                capabilities: model_router::Capabilities {
                    context_tokens: 8192,
                    max_output_tokens: 2048,
                    inputs: text.clone(),
                    outputs: text.clone(),
                    tools: false,
                    json: true,
                },
                input_price_per_mtok: 0.2,
                output_price_per_mtok: 0.6,
                latency_ms: 180,
                health: 0.99,
            },
            Endpoint {
                name: "balanced".into(),
                capabilities: model_router::Capabilities {
                    context_tokens: 32768,
                    max_output_tokens: 4096,
                    inputs: vec![Modality::Text, Modality::Image],
                    outputs: text.clone(),
                    tools: true,
                    json: true,
                },
                input_price_per_mtok: 1.5,
                output_price_per_mtok: 4.0,
                latency_ms: 100,
                health: 0.97,
            },
            Endpoint {
                name: "fast".into(),
                capabilities: model_router::Capabilities {
                    context_tokens: 16384,
                    max_output_tokens: 2048,
                    inputs: text.clone(),
                    outputs: text,
                    tools: false,
                    json: false,
                },
                input_price_per_mtok: 0.8,
                output_price_per_mtok: 1.2,
                latency_ms: 70,
                health: 0.92,
            },
        ],
        weights: Weights {
            latency: 0.35,
            cost: 0.55,
            health: 0.10,
        },
        minimum_health: 0.7,
    }
}
fn synthetic_requests(count: usize) -> Vec<Request> {
    (0..count)
        .map(|i| Request {
            id: format!("synthetic-{i:04}"),
            input_tokens: 300 + (i as u32 * 37) % 4000,
            max_output_tokens: 100 + (i as u32 * 19) % 1500,
            input: if i % 7 == 0 {
                vec![Modality::Text, Modality::Image]
            } else {
                vec![Modality::Text]
            },
            output: vec![Modality::Text],
            tools: i % 5 == 0,
            json: i % 3 == 0,
            max_cost: 0.0,
            max_latency_ms: 0,
            deadline_ms: 2000,
        })
        .collect()
}
