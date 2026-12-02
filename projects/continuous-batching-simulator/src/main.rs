use continuous_batching_simulator::{generate, simulate, Config, Policy, Request};
use std::{env, fs::File, io::{self, BufRead, BufReader, Write}};

fn value(args:&[String],key:&str,default:&str)->String { args.iter().position(|v|v==key).and_then(|i|args.get(i+1)).cloned().unwrap_or_else(||default.into()) }
fn main()->Result<(),Box<dyn std::error::Error>> {
    let args:Vec<String>=env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("generate")=>{ let seed=value(&args,"--seed","1").parse()?; let count=value(&args,"--count","100").parse()?; let gap=value(&args,"--arrival-gap-ms","1").parse()?; let path=value(&args,"--output","-"); let mut out:Box<dyn Write>=if path=="-" {Box::new(io::stdout())} else {Box::new(File::create(path)?)}; for r in generate(seed,count,gap) { writeln!(out,"{}",serde_json::to_string(&r)?)?; } }
        Some("compare")=>{ let path=value(&args,"--input","-"); let input:Box<dyn BufRead>=if path=="-" {Box::new(BufReader::new(io::stdin()))} else {Box::new(BufReader::new(File::open(path)?))}; let requests:Vec<Request>=input.lines().map(|line|line.map_err(|e|e.to_string())).collect::<Result<Vec<_>,_>>()?.into_iter().filter(|l|!l.trim().is_empty()).map(|l|serde_json::from_str(&l).map_err(|e|e.to_string())).collect::<Result<_,_>>()?; let cfg=Config{token_budget:value(&args,"--token-budget","128").parse()?,..Config::default()}; let policies=value(&args,"--policies","fifo,fair").split(',').map(Policy::parse).collect::<Result<Vec<_>,_>>()?; let output=policies.into_iter().map(|p|simulate(&requests,p,&cfg)).collect::<Result<Vec<_>,_>>()?; println!("{}",serde_json::to_string_pretty(&output)?); }
        _=>eprintln!("Usage: continuous-batching-simulator generate [--seed N --count N --arrival-gap-ms N --output FILE]\n       continuous-batching-simulator compare [--input FILE --policies fifo,fair --token-budget N]"),
    }
    Ok(())
}
