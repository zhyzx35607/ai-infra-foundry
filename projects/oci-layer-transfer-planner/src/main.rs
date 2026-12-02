use oci_layer_transfer_planner::parse_bounded;
use std::{env,fs,io::{self,Read}};
fn run()->Result<(),String>{let mut args=env::args_os().skip(1);let bytes=if let Some(path)=args.next(){if args.next().is_some(){return Err("usage: oci-layer-transfer-planner [scenario.json]".into());}fs::read(path).map_err(|e|e.to_string())?}else{let mut b=Vec::new();io::stdin().take((oci_layer_transfer_planner::MAX_INPUT_BYTES+1) as u64).read_to_end(&mut b).map_err(|e|e.to_string())?;b};let s=parse_bounded(&bytes)?;let plan=s.plan()?;serde_json::to_writer(io::stdout().lock(),&plan).map_err(|e|e.to_string())?;println!();Ok(())}
fn main(){if let Err(e)=run(){eprintln!("oci-layer-transfer-planner: {e}");std::process::exit(2);}}
