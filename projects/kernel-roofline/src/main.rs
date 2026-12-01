use kernel_roofline::{estimate, fusion_candidates, FusionLimits, MachineProfile, Workload};
use serde::Deserialize;
use std::io::{self, BufRead};
#[derive(Deserialize)]
struct Record {
    workload: Workload,
    profiles: Vec<MachineProfile>,
    #[serde(default)]
    fusion_limits: Option<FusionConfig>,
}
#[derive(Deserialize)]
struct FusionConfig {
    max_operations: usize,
    max_shared_memory_bytes: u64,
    max_registers_per_thread: u32,
    max_threads: u32,
}
fn main() {
    let mut failed = false;
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let result=line.map_err(|e|e.to_string()).and_then(|s|serde_json::from_str::<Record>(&s).map_err(|e|e.to_string())).and_then(|r| { let limits=r.fusion_limits.map(|x|FusionLimits{max_operations:x.max_operations,max_shared_memory_bytes:x.max_shared_memory_bytes,max_registers_per_thread:x.max_registers_per_thread,max_threads:x.max_threads}).unwrap_or_default(); let mut reports=Vec::new(); for p in &r.profiles { reports.push(serde_json::json!({"estimate":estimate(&r.workload,p)?,"fusion_candidates":fusion_candidates(&r.workload,p,limits)?})); } Ok(serde_json::json!({"line":index+1,"workload":r.workload.name,"reports":reports})) });
        match result {
            Ok(value) => println!("{value}"),
            Err(error) => {
                failed = true;
                println!("{}", serde_json::json!({"line":index+1,"error":error}));
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
