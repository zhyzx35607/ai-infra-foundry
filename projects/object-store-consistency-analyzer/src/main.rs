use object_store_consistency_analyzer::{analyze, parse_jsonl, Profile};
use std::{env, fs::File, io::{self, BufReader, Read}, process::ExitCode};

fn run() -> Result<(), String> {
    let mut profile=Profile::Strong;
    let mut path=None;
    let mut args=env::args().skip(1);
    while let Some(arg)=args.next() {
        match arg.as_str() {
            "--profile" => profile=match args.next().as_deref() { Some("strong")=>Profile::Strong,Some("read-after-write")=>Profile::ReadAfterWrite,Some("eventual")=>Profile::Eventual,_=>return Err("--profile expects strong, read-after-write, or eventual".into()) },
            "-h"|"--help" => { println!("Usage: object-store-consistency-analyzer [--profile strong|read-after-write|eventual] [TRACE.jsonl]\nReads JSONL operations from TRACE.jsonl or stdin and emits a stable JSON report."); return Ok(()) },
            _ if arg.starts_with('-')=>return Err(format!("unknown option {arg}")),
            _ if path.is_none()=>path=Some(arg),
            _=>return Err("only one input path is accepted".into()),
        }
    }
    let mut text=String::new();
    if let Some(path)=path { BufReader::new(File::open(path).map_err(|e|e.to_string())?).read_to_string(&mut text).map_err(|e|e.to_string())?; }
    else { io::stdin().read_to_string(&mut text).map_err(|e|e.to_string())?; }
    let ops=parse_jsonl(io::Cursor::new(text)).map_err(|e|e.to_string())?;
    let report=analyze(&ops,profile);
    println!("{}",serde_json::to_string(&report).map_err(|e|e.to_string())?);
    Ok(())
}
fn main()->ExitCode { match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("error: {e}");ExitCode::FAILURE}} }
