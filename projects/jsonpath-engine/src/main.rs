use jsonpath_engine::{Limits, Query};
use serde_json::Value;
use std::{env, fs, io::{self, BufRead}, process};
fn run()->Result<(),String>{let mut a=env::args().skip(1);let expr=a.next().ok_or("usage: jsonpath EXPRESSION FILE [--jsonl]")?;let path=a.next().ok_or("usage: jsonpath EXPRESSION FILE [--jsonl]")?;let jsonl=a.any(|x|x=="--jsonl");let q=Query::compile(&expr,Limits::default()).map_err(|e|e.to_string())?;if path=="-"||jsonl{let input=if path=="-"{io::stdin().lock().lines().collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?}else{fs::read_to_string(path).map_err(|e|e.to_string())?.lines().map(str::to_owned).collect()};for line in input{if line.trim().is_empty(){continue}let v:Value=serde_json::from_str(&line).map_err(|e|e.to_string())?;emit(&q,&v)?;}}else{let v:Value=serde_json::from_slice(&fs::read(path).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;emit(&q,&v)?;}Ok(())}
fn emit(q:&Query,v:&Value)->Result<(),String>{for item in q.evaluate(v).map_err(|e|e.to_string())?{println!("{}",serde_json::to_string(item).map_err(|e|e.to_string())?);}Ok(())}
fn main(){if let Err(e)=run(){eprintln!("{e}");process::exit(2)}}
