use grpc_framing_auditor::{Limits, Parser};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
};

#[derive(Deserialize)]
struct Record {
    stream_id: String,
    #[serde(default)]
    data: Option<serde_json::Value>,
    #[serde(default)]
    end: bool,
    #[serde(default)]
    uncompressed_sizes: Vec<SizeMetadata>,
}

#[derive(Deserialize)]
struct SizeMetadata {
    message_index: u64,
    uncompressed_length: u32,
}

fn decode_data(v: serde_json::Value) -> Result<Vec<u8>, String> {
    if let Some(a) = v.as_array() {
        return a
            .iter()
            .map(|x| {
                x.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| "data array must contain byte values".to_string())
            })
            .collect();
    }
    if let Some(s) = v.as_str() {
        let h = s.strip_prefix("0x").unwrap_or(s);
        if h.len() % 2 != 0 {
            return Err("hex data must have even length".into());
        }
        return (0..h.len())
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(&h[i..i + 2], 16).map_err(|_| "invalid hex data".to_string())
            })
            .collect();
    }
    Err("data must be a byte array or hex string".into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let limits = Limits {
        max_message_bytes: args
            .get(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(Limits::default().max_message_bytes),
        max_cumulative_bytes: args
            .get(2)
            .and_then(|s| s.parse().ok())
            .unwrap_or(Limits::default().max_cumulative_bytes),
        max_compression_ratio: args
            .get(3)
            .and_then(|s| s.parse().ok())
            .unwrap_or(Limits::default().max_compression_ratio),
    };
    let stdin = io::stdin();
    let mut parsers: BTreeMap<String, Parser> = BTreeMap::new();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let rec: Record = serde_json::from_str(&line)?;
        let parser = parsers
            .entry(rec.stream_id.clone())
            .or_insert_with(|| Parser::new(rec.stream_id.clone(), limits));
        for metadata in rec.uncompressed_sizes {
            parser.set_uncompressed_size(metadata.message_index, metadata.uncompressed_length);
        }
        if let Some(data) = rec.data {
            parser.feed(&decode_data(data).map_err(io::Error::other)?);
        }
        if rec.end {
            let parser = parsers.remove(&rec.stream_id).unwrap();
            println!("{}", serde_json::to_string(&parser.finish())?);
        }
    }
    for (_, parser) in parsers {
        println!("{}", serde_json::to_string(&parser.finish())?);
    }
    Ok(())
}
