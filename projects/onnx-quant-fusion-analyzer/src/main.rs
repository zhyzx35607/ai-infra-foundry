use onnx_quant_fusion_analyzer::{analyze, onnx::parse_model};
use std::{env, fs, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: onnx-quant-fusion-analyzer <model.onnx>")?;
    if args.next().is_some() {
        return Err("expected one model path".into());
    }
    let bytes = fs::read(path)?;
    let graph = parse_model(&bytes)?;
    println!("{}", serde_json::to_string_pretty(&analyze(&graph))?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("onnx-quant-fusion-analyzer: {e}");
        process::exit(2);
    }
}
