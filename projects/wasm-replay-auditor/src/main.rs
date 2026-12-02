use std::{env,fs,io};
use wasm_replay_auditor::{analyze,compare,parse_trace,Import,Limits};
use serde::Serialize;
#[derive(Serialize)] struct Output { report: wasm_replay_auditor::Report, divergence: Option<wasm_replay_auditor::Finding> }
fn run()->Result<(),String>{
 let a:Vec<String>=env::args().skip(1).collect(); if a.len()<2 {return Err("usage: wasm-replay-auditor IMPORTS.json TRACE.jsonl [REPLAY.jsonl] [--max-bytes N] [--max-line N] [--max-calls N]".into())}
 let (mut lim,mut paths)=(Limits::default(),Vec::new()); let mut it=a.iter(); while let Some(x)=it.next(){match x.as_str(){"--max-bytes"=>lim.bytes=it.next().ok_or("missing limit")?.parse().map_err(|_|"invalid limit")?,"--max-line"=>lim.line_bytes=it.next().ok_or("missing limit")?.parse().map_err(|_|"invalid limit")?,"--max-calls"=>lim.calls=it.next().ok_or("missing limit")?.parse().map_err(|_|"invalid limit")?,_=>paths.push(x)}}
 if paths.len()<2||paths.len()>3{return Err("expected two or three input paths".into())}
 let imports:Vec<Import>=serde_json::from_slice(&fs::read(paths[0].as_str()).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
 let calls=parse_trace(fs::File::open(paths[1].as_str()).map_err(|e|e.to_string())?,lim)?;
 let divergence=if paths.len()==3 {Some(parse_trace(fs::File::open(paths[2].as_str()).map_err(|e|e.to_string())?,lim)?)} else {None};
 let output=Output{report:analyze(&imports,&calls),divergence:divergence.and_then(|d|compare(&calls,&d))};
 println!("{}",serde_json::to_string(&output).map_err(|e|e.to_string())?); Ok(())
}
fn main(){if let Err(e)=run(){let _=io::Write::write_all(&mut io::stderr(),format!("{e}\n").as_bytes());std::process::exit(2)}}
