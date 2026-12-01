use onnx_graph_auditor::{audit_file, Limits};
use std::{env, time::Instant};
fn main() {
    let path = env::args()
        .nth(1)
        .unwrap_or_else(|| "fixtures/large.onnx".into());
    let start = Instant::now();
    let report = audit_file(&path, &Limits::default()).expect("read fixture");
    println!(
        "file={path} nodes={} valid={} elapsed_us={}",
        report.summary.nodes,
        report.valid,
        start.elapsed().as_micros()
    );
}
