use quantized_kernel_harness::{run_workload, Quantization};
use serde::Serialize;

#[derive(Serialize)]
struct Report { schema_version: u32, seed: u64, workloads: Vec<quantized_kernel_harness::WorkloadResult> }

fn main() {
    let mut args = std::env::args().skip(1);
    let bits = match args.next().as_deref().unwrap_or("int4") { "int4" => Quantization::Int4, "int8" => Quantization::Int8, other => { eprintln!("unsupported quantization: {other}"); std::process::exit(2); } };
    let scale: f32 = args.next().as_deref().unwrap_or("0.125").parse().unwrap_or_else(|_| { eprintln!("scale must be a positive number"); std::process::exit(2); });
    if !scale.is_finite() || scale <= 0.0 { eprintln!("scale must be finite and positive"); std::process::exit(2); }
    let shapes = [(8,16,12),(16,32,24),(4,7,5)];
    let workloads = shapes.iter().enumerate().map(|(i,&(m,k,n))| run_workload(&format!("generated-{i}"),m,k,n,bits,scale,true).expect("valid generated workload")).collect();
    let report = Report { schema_version:1,seed:297,workloads };
    println!("{}",serde_json::to_string(&report).expect("serialize report"));
}
