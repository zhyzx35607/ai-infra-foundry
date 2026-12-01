use mergeable_quantile_sketch::Sketch;
use serde_json::{json, Value};
use std::{env, fs::File, io::{self, BufRead, BufReader}, process};

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".into());
    match command.as_str() {
        "ingest" => ingest(args.collect()),
        "synthetic" => synthetic(args.collect()),
        "bench" => benchmark(args.collect()),
        "help" | "--help" | "-h" => { println!("mergeable-quantile-sketch <ingest|synthetic|bench> [options]\n  ingest [--width N] [--quantiles 0.5,0.9,0.99] [FILE|-]\n  synthetic [--count N] [--seed N] [--distribution uniform|skewed|heavy] [--width N]\n  bench [--count N] [--seed N] [--width N]"); Ok(()) },
        _ => Err(format!("unknown command '{command}' (see --help)")),
    }
}

fn options(args: Vec<String>) -> Result<(std::collections::BTreeMap<String, String>, Option<String>), String> {
    let mut opts = std::collections::BTreeMap::new(); let mut path = None; let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg.starts_with("--") { let value = iter.next().ok_or_else(|| format!("{arg} requires a value"))?; opts.insert(arg, value); }
        else if path.is_none() { path = Some(arg); } else { return Err("unexpected extra argument".into()); }
    }
    Ok((opts, path))
}
fn parse<T: std::str::FromStr>(opts: &std::collections::BTreeMap<String,String>, name: &str, default: T) -> Result<T,String> { opts.get(name).map(|v| v.parse().map_err(|_| format!("invalid {name}"))).unwrap_or(Ok(default)) }

fn ingest(args: Vec<String>) -> Result<(), String> {
    let (opts, path) = options(args)?;
    let width = parse(&opts, "--width", 12u8)?; let mut sketch = Sketch::new(width)?;
    let mut reader: Box<dyn BufRead> = match path.as_deref().unwrap_or("-") { "-" => Box::new(BufReader::new(io::stdin().lock())), p => Box::new(BufReader::new(File::open(p).map_err(|e| format!("{p}: {e}"))?)) };
    let mut line = String::new(); let mut index=0usize;
    loop { line.clear(); if reader.read_line(&mut line).map_err(|e| e.to_string())? == 0 { break; } index+=1;
        if line.len()>1_048_576 { return Err(format!("line {index} exceeds 1 MiB")); }
        if line.trim().is_empty() { continue; }
        let row: Value = serde_json::from_str(&line).map_err(|e| format!("line {index}: {e}"))?;
        let value = if let Some(n) = row.as_f64() { n } else { row.get("value").and_then(Value::as_f64).ok_or_else(|| format!("line {index}: expected a number or object with numeric 'value'"))? };
        sketch.insert(value).map_err(|e| format!("line {index}: {e}"))?;
    }
    let qs = opts.get("--quantiles").map(String::as_str).unwrap_or("0.5,0.9,0.99");
    let quantiles: Result<Vec<_>,_> = qs.split(',').map(|q| q.parse::<f64>().map_err(|_| format!("invalid quantile '{q}'"))).collect();
    let values: Result<Vec<_>,String> = quantiles?.into_iter().map(|q| Ok(json!({"q":q,"value":sketch.quantile(q)?}))).collect();
    println!("{}", json!({"version":1,"count":sketch.count(),"width":sketch.width(),"bins":sketch.bin_count(),"rank_error_bound":sketch.rank_error_bound(),"quantiles":values?,"summary":sketch.to_json()?}));
    Ok(())
}

fn generate(count: usize, seed: u64, distribution: &str) -> Result<Vec<f64>, String> {
    let mut rng = seed.max(1); let mut next = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; (rng >> 11) as f64 / ((1u64 << 53) as f64) };
    let mut out = Vec::with_capacity(count);
    for _ in 0..count { let u = next().max(f64::MIN_POSITIVE); let v = match distribution {
        "uniform" => u,
        "skewed" => u * u * u,
        "heavy" => { let sign = if next() < 0.5 { -1.0 } else { 1.0 }; sign * (1.0 / u - 1.0) },
        _ => return Err(format!("unknown distribution '{distribution}'")),
    }; out.push(v); }
    Ok(out)
}
fn synthetic(args: Vec<String>) -> Result<(), String> {
    let (opts, _) = options(args)?; let count=parse(&opts,"--count",10000usize)?; let seed=parse(&opts,"--seed",1u64)?; let dist=opts.get("--distribution").map(String::as_str).unwrap_or("uniform");
    for value in generate(count,seed,dist)? { println!("{}", json!({"value":value})); } Ok(())
}
fn benchmark(args: Vec<String>) -> Result<(), String> {
    let (opts, _) = options(args)?; let count=parse(&opts,"--count",100000usize)?; let seed=parse(&opts,"--seed",17u64)?; let width=parse(&opts,"--width",12u8)?;
    let mut results=Vec::new();
    for dist in ["uniform","skewed","heavy"] {
        let mut data=generate(count,seed,dist)?; let mut sketch=Sketch::new(width)?; for &v in &data { sketch.insert(v)?; } data.sort_by(f64::total_cmp);
        let mut max_rank_error=0.0f64;
        for q in [0.5,0.9,0.99,0.999] { let estimate=sketch.quantile(q)?.unwrap(); let lower=data.partition_point(|v| *v < estimate) as f64 / count.max(1) as f64; let upper=data.partition_point(|v| *v <= estimate) as f64 / count.max(1) as f64; let error=if q<lower { lower-q } else if q>upper { q-upper } else { 0.0 }; max_rank_error=max_rank_error.max(error); }
        let budget=sketch.rank_error_bound();
        results.push(json!({"distribution":dist,"count":count,"bins":sketch.bin_count(),"summary_bytes":sketch.to_json()?.len(),"exact_f64_bytes":count*8,"max_rank_error":max_rank_error,"rank_error_bound":budget,"within_bound":max_rank_error<=budget+1.0/count.max(1) as f64}));
    }
    println!("{}",json!({"seed":seed,"width":width,"results":results})); Ok(())
}
