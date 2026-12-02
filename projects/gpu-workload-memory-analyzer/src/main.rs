use gpu_workload_memory_analyzer::Workload;
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn run() -> Result<i32, String> {
    let args: Vec<String> = env::args().collect();
    if args.len() > 2 {
        return Err("usage: gpu-workload-memory-analyzer [workload.json]".into());
    }
    let input = if let Some(path) = args.get(1) {
        fs::read_to_string(path).map_err(|e| format!("read workload: {e}"))?
    } else {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("read stdin: {e}"))?;
        s
    };
    let report = Workload::parse(&input)?.analyze()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(if report.feasible { 0 } else { 2 })
}
fn main() {
    match run() {
        Ok(code) => process::exit(code),
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(1);
        }
    }
}
