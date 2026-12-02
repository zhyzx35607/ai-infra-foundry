use std::{env, fs, process};
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = env::args().skip(1).collect();
    if a.len() != 1 {
        return Err("usage: onnx-graph-scheduler MODEL.onnx".into());
    }
    let b = fs::read(&a[0])?;
    let p = onnx_graph_scheduler::analyze(&b)?;
    println!("{}", serde_json::to_string_pretty(&p)?);
    Ok(())
}
