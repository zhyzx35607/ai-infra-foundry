use prefix_cache_policy_sim::{generate, read_trace, simulate, write_trace, Generator, Policy};
use std::{
    env,
    fs::File,
    io::{BufReader, BufWriter},
    process::ExitCode,
};
fn run() -> Result<(), String> {
    let a: Vec<String> = env::args().skip(1).collect();
    match a.first().map(String::as_str){Some("generate") if a.len()==3=>{let n=a[1].parse().map_err(|_|"invalid request count")?;let rows=generate(&Generator{seed:1,requests:n,prefixes:32,max_tokens:256})?;write_trace(&mut BufWriter::new(File::create(&a[2]).map_err(|e|e.to_string())?),&rows)},Some("simulate") if a.len()==3=>{let cap=a[2].parse().map_err(|_|"invalid capacity")?;let rows=read_trace(BufReader::new(File::open(&a[1]).map_err(|e|e.to_string())?))?;for p in Policy::all(){let r=simulate(&rows,cap,p)?;println!("{}",serde_json::to_string(&r).map_err(|e|e.to_string())?)}Ok(())},_=>Err("usage: prefix-cache-policy-sim generate REQUESTS TRACE.jsonl | simulate TRACE.jsonl CAPACITY_TOKENS".into())}
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
