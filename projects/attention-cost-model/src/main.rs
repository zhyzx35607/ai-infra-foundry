use attention_cost_model::{estimate, Workload};
use serde::Deserialize;
use std::{env, io::{self, BufRead}, process};
#[derive(Deserialize)] #[serde(tag="operation", rename_all="snake_case")]
enum Request { Estimate { workload: Workload }, Sweep { workload: Workload, parameter: String, values: Vec<u64> } }
fn main() { if let Err(e)=run() { eprintln!("attention-cost-model: {e}"); process::exit(2); } }
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.as_slice()!=["--jsonl"] && args.as_slice()!=["--help"] && args.as_slice()!=["-h"] { return Err("usage: attention-cost-model --jsonl (one JSON request per line)".into()); }
    if args.len()==1 && args[0]!="--jsonl" { println!("{}", "Usage: attention-cost-model --jsonl\nJSONL requests: {\"operation\":\"estimate\",\"workload\":{...}} or sweep with parameter and values."); return Ok(()); }
    for line in io::stdin().lock().lines() {
        let line=line?; if line.trim().is_empty() { continue; }
        let req: Request=serde_json::from_str(&line)?;
        let output=match req {
            Request::Estimate{workload} => serde_json::to_value(estimate(&workload)?)?,
            Request::Sweep{workload,parameter,values} => {
                if values.is_empty() || values.len()>128 { return Err("sweep values must contain 1..=128 entries".into()); }
                let mut reports=Vec::new();
                for v in values { let mut w=workload.clone(); match parameter.as_str() { "batch"=>w.batch=v,"sequence"=>w.sequence=v,"query_heads"=>w.query_heads=v,"kv_heads"=>w.kv_heads=v,"head_dim"=>w.head_dim=v,"element_bytes"=>w.element_bytes=v,"kv_element_bytes"=>w.kv_element_bytes=v,"tile_q"=>w.tile_q=v,"tile_k"=>w.tile_k=v,_=>return Err(format!("unsupported sweep parameter {parameter}").into()) }; reports.push(estimate(&w)?); }
                serde_json::json!({"report_version":1,"parameter":parameter,"reports":reports})
            }
        };
        println!("{}",serde_json::to_string(&output)?);
    }
    Ok(())
}
