use async_backpressure_analyzer::{simulate, Workload};
use serde_json::{json, Value};
use std::{env, fs, process};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let mut a = env::args().skip(1);
    let cmd = a.next().unwrap_or_else(|| "help".into());
    let args: Vec<_> = a.collect();
    match cmd.as_str() {
        "simulate" => {
            let p = args.first().ok_or("simulate requires workload JSON path")?;
            let w: Workload = serde_json::from_slice(&fs::read(p).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string(&simulate(&w)?).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "sweep" => sweep(args),
        _ => {
            println!("async-backpressure <simulate FILE | sweep FILE --capacities 1,4 --concurrency 1,2>");
            Ok(())
        }
    }
}
fn sweep(args: Vec<String>) -> Result<(), String> {
    let p = args.first().ok_or("sweep requires workload JSON path")?;
    let mut w: Workload = serde_json::from_slice(&fs::read(p).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut caps = vec![];
    let mut conc = vec![];
    let mut i = 1;
    while i < args.len() {
        if i + 1 >= args.len() {
            return Err("option requires value".into());
        }
        match args[i].as_str() {
            "--capacities" => caps = parse(&args[i + 1])?,
            "--concurrency" => conc = parse(&args[i + 1])?,
            x => return Err(format!("unknown option {x}")),
        }
        i += 2
    }
    if caps.is_empty() {
        caps.push(w.stages[0].capacity)
    }
    if conc.is_empty() {
        conc.push(w.stages[0].concurrency)
    }
    let mut rows = Vec::new();
    for &c in &caps {
        for &k in &conc {
            for s in &mut w.stages {
                s.capacity = c;
                s.concurrency = k
            }
            rows.push(json!({"capacity":c,"concurrency":k,"report":simulate(&w)?}));
        }
    }
    println!(
        "{}",
        serde_json::to_string(&json!({"version":1,"results":rows})).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn parse(s: &str) -> Result<Vec<usize>, String> {
    s.split(',')
        .map(|x| x.parse().map_err(|_| format!("invalid integer {x}")))
        .collect()
}
#[allow(dead_code)]
fn _value(_: Value) {}
