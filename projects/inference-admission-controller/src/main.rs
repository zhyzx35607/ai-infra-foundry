use inference_admission_controller::{replay, Config, Request};
use serde::Deserialize;
use std::{io::{self, BufRead}, process};
#[derive(Deserialize)]
#[serde(untagged)]
enum Row { Config { config: Config }, Request { request: Request } }
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin=io::stdin(); let mut config=None; let mut requests=Vec::new();
    for (index,line) in stdin.lock().lines().enumerate() { let line=line?; if line.trim().is_empty(){continue} let row:Row=serde_json::from_str(&line).map_err(|e|format!("line {}: {e}",index+1))?; match row {Row::Config{config:c} if config.is_none()=>config=Some(c),Row::Config{..}=>return Err("duplicate config".into()),Row::Request{request}=>requests.push(request)} }
    let report=replay(&config.ok_or("missing config")?,&requests)?; serde_json::to_writer(io::stdout().lock(),&report)?; Ok(())
}
fn main(){if let Err(e)=run(){eprintln!("{e}");process::exit(2)}}
