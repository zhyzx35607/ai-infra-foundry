use protobuf_rpc_dispatch_compiler::{compile, Limits};
use std::{env, fs, process};

fn main() {
    if let Err(error) = run() { eprintln!("{error}"); process::exit(2); }
}

fn run() -> Result<(), String> {
    let mut args=env::args().skip(1); let mut input=None; let mut output=None; let mut limits=Limits::default();
    while let Some(arg)=args.next() {
        let value=|args:&mut std::iter::Skip<std::env::Args>| args.next().ok_or_else(||format!("missing value for {arg}"));
        match arg.as_str() {
            "--input"|"-i"=>input=Some(value(&mut args)?),
            "--output"|"-o"=>output=Some(value(&mut args)?),
            "--max-bytes"=>limits.max_bytes=parse(&value(&mut args)?,&arg)?,
            "--max-files"=>limits.max_files=parse(&value(&mut args)?,&arg)?,
            "--max-services"=>limits.max_services=parse(&value(&mut args)?,&arg)?,
            "--max-methods"=>limits.max_methods=parse(&value(&mut args)?,&arg)?,
            "--max-messages"=>limits.max_messages=parse(&value(&mut args)?,&arg)?,
            "--max-depth"=>limits.max_depth=parse(&value(&mut args)?,&arg)?,
            "--help"|"-h"=>{ println!("Usage: protobuf-rpc-dispatch-compiler --input FILE [--output FILE] [--max-bytes N --max-files N --max-services N --max-methods N --max-messages N --max-depth N]"); return Ok(()) },
            _=>return Err(format!("unknown argument {arg}")),
        }
    }
    let input=input.ok_or_else(||"--input is required".to_owned())?;
    let data=fs::read(input).map_err(|e|format!("cannot read descriptor: {e}"))?;
    let manifest=compile(&data,limits).map_err(|e|e.to_string())?;
    let json=serde_json::to_string_pretty(&manifest).map_err(|e|e.to_string())?+"\n";
    if let Some(path)=output { fs::write(path,json).map_err(|e|format!("cannot write manifest: {e}"))?; } else { print!("{json}"); }
    Ok(())
}
fn parse(value:&str,name:&str)->Result<usize,String>{value.parse().map_err(|_|format!("invalid value for {name}"))}
