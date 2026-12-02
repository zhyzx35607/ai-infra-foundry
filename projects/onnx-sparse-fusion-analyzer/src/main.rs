use onnx_sparse_fusion_analyzer::Model;
use std::{env, fs, process};

fn main() {
    let path = env::args().nth(1).unwrap_or_else(|| { eprintln!("usage: onnx-sparse-fusion-analyzer MODEL.json"); process::exit(2) });
    let result = fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| serde_json::from_str::<Model>(&s).map_err(|e| e.to_string())).and_then(|m| m.analyze()).and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()));
    match result { Ok(json) => println!("{json}"), Err(e) => { eprintln!("onnx-sparse-fusion-analyzer: {e}"); process::exit(2); } }
}
