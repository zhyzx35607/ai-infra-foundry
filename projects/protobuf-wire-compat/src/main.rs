use protobuf_wire_compat::{analyze, parse_descriptor};
use std::{env,fs,process};
fn main() { if let Err(e)=run() { eprintln!("{e}"); process::exit(2); } }
fn run()->Result<(),Box<dyn std::error::Error>> { let args:Vec<_>=env::args().skip(1).collect(); if args.len()!=4 || args[0]!="compare" || args[2]!="--candidate" { return Err("usage: protobuf-wire-compat compare BASELINE.json --candidate CANDIDATE.json".into()); } let baseline=parse_descriptor(&fs::read_to_string(&args[1])?)?; let candidate=parse_descriptor(&fs::read_to_string(&args[3])?)?; println!("{}",serde_json::to_string_pretty(&analyze(&baseline,&candidate))?); Ok(()) }
