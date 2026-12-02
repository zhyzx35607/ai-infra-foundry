use onnx_memory_planner::analyze_file;
use std::{env, fs};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: onnx-memory-planner <model.onnx> [report.json]")?;
    let report = analyze_file(path)?;
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(out) = args.next() {
        fs::write(out, json)?
    } else {
        println!("{json}")
    }
    Ok(())
}
