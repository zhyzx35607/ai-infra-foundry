use mmap_workload_analyzer::{read_trace, simulate, synthetic, Config, Pattern, Replacement, DEFAULT_MAX_RECORDS};
use std::{env, fs::File, io::{self, BufReader}, process};

fn run() -> Result<(),String> {
    let mut args=env::args().skip(1); let cmd=args.next().unwrap_or_else(||"--help".into());
    let (mut page_size,mut cache_pages,mut readahead,mut count,mut seed,mut max_records)=(4096u64,256usize,0usize,100usize,42u64,DEFAULT_MAX_RECORDS);
    let mut replacement=Replacement::Lru; let mut path=None; let mut pattern=Pattern::Sequential;
    while let Some(arg)=args.next() { match arg.as_str() {
        "--page-size"=>page_size=args.next().ok_or("--page-size requires value")?.parse().map_err(|_|"invalid page size")?,
        "--cache-pages"=>cache_pages=args.next().ok_or("--cache-pages requires value")?.parse().map_err(|_|"invalid cache pages")?,
        "--readahead"=>readahead=args.next().ok_or("--readahead requires value")?.parse().map_err(|_|"invalid readahead")?,
        "--replacement"=>replacement=match args.next().as_deref(){Some("lru")=>Replacement::Lru,Some("fifo")=>Replacement::Fifo,_=>return Err("replacement must be lru or fifo".into())},
        "--count"=>count=args.next().ok_or("--count requires value")?.parse().map_err(|_|"invalid count")?,
        "--seed"=>seed=args.next().ok_or("--seed requires value")?.parse().map_err(|_|"invalid seed")?,
        "--max-records"=>max_records=args.next().ok_or("--max-records requires value")?.parse().map_err(|_|"invalid max records")?,
        "--pattern"=>pattern=match args.next().as_deref(){Some("sequential")=>Pattern::Sequential,Some("random")=>Pattern::Random,Some("strided")=>Pattern::Strided,_=>return Err("pattern must be sequential, random, or strided".into())},
        "--help"|"-h"=>{println!("Usage: mmap-workload-analyzer <analyze|synthetic> [trace.jsonl] [--page-size N --cache-pages N --replacement lru|fifo --readahead N --max-records N]\nsynthetic options: --pattern sequential|random|strided --count N --seed N\nTrace records: {{\"timestamp\":0,\"file\":\"data.bin\",\"offset\":0,\"length\":4096}}");return Ok(())},
        _ if path.is_none()=>path=Some(arg), _=>return Err(format!("unexpected argument {arg}"))
    }}
    let events=if cmd=="synthetic" {synthetic(count,seed,pattern)} else if cmd=="analyze" {let name=path.ok_or("analyze requires trace path or - for stdin")?;let reader:Box<dyn io::BufRead>=if name=="-" {Box::new(io::BufReader::new(io::stdin().lock()))} else {Box::new(BufReader::new(File::open(&name).map_err(|e|format!("{name}: {e}"))?))};read_trace(reader,max_records)?} else {return Err("command must be analyze or synthetic".into())};
    let report=simulate(&events,&Config{page_size,cache_pages,replacement,readahead_pages:readahead})?;
    println!("{}",serde_json::to_string(&report).map_err(|e|e.to_string())?); Ok(())
}
fn main(){if let Err(e)=run(){eprintln!("error: {e}");process::exit(2)}}
