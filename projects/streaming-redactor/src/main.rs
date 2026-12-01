use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use streaming_redactor::{Config, Redacted, Redactor};

#[derive(Deserialize)]
struct Input {
    text: String,
}

#[derive(Serialize)]
struct Output {
    redacted: String,
    detections: Vec<streaming_redactor::Detection>,
    offsets: Vec<streaming_redactor::OffsetSegment>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut chunk_size = 64;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--chunk-size" {
            chunk_size = args.next().ok_or("missing --chunk-size value")?.parse()?;
        } else {
            return Err(format!("unknown argument {arg}").into());
        }
    }
    if chunk_size == 0 {
        return Err("chunk size must be positive".into());
    }
    for line in io::stdin().lock().lines() {
        let input: Input = serde_json::from_str(&line?)?;
        let mut redactor = Redactor::new(Config::default())?;
        let mut result = Redacted {
            text: String::new(),
            detections: Vec::new(),
            offsets: Vec::new(),
        };
        for chunk in input.text.as_bytes().chunks(chunk_size) {
            let part = redactor.feed(chunk)?;
            result.text.push_str(&part.text);
            result.detections.extend(part.detections);
            result.offsets.extend(part.offsets);
        }
        let tail = redactor.finish()?;
        result.text.push_str(&tail.text);
        result.detections.extend(tail.detections);
        result.offsets.extend(tail.offsets);
        println!(
            "{}",
            serde_json::to_string(&Output {
                redacted: result.text,
                detections: result.detections,
                offsets: result.offsets
            })?
        );
    }
    Ok(())
}
