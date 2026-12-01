use clap::{Parser, Subcommand, ValueEnum};
use std::{fs::File, io::Write, path::PathBuf};
use wal_inspector::{analyze, encode, Config};

#[derive(Parser)] #[command(about="Inspect framed WAL files without modifying them")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)] enum Command {
 Analyze { input:PathBuf, #[arg(long,default_value_t=16*1024*1024)] max_record_size:usize, #[arg(long,value_enum,default_value_t=Format::Json)] format:Format },
 Generate { output:PathBuf, #[arg(value_enum)] scenario:Scenario },
}
#[derive(Clone,Copy,ValueEnum)] enum Format{Json,Text}
#[derive(Clone,Copy,ValueEnum)] enum Scenario{Clean,Truncated,Corrupt}
fn main(){if let Err(e)=run(){eprintln!("{e}");std::process::exit(2)}}
fn run()->Result<(),Box<dyn std::error::Error>>{match Cli::parse().command{
 Command::Analyze{input,max_record_size,format}=>{let report=analyze(File::open(input)?,Config{max_record_size})?;match format{Format::Json=>println!("{}",serde_json::to_string(&report)?),Format::Text=>println!("finding={:?} safe_offset={} frames={} last_sequence={:?} detail={}",report.finding,report.safe_offset,report.frames,report.last_sequence,report.detail.as_deref().unwrap_or("-"))}},
 Command::Generate{output,scenario}=>{let mut b=Vec::new();for i in 1..=3 {b.extend(encode(i,7,if i==1{1}else if i==3{2}else{0},format!("record-{i}").as_bytes()));}match scenario{Scenario::Clean=>{},Scenario::Truncated=>{b.truncate(b.len()-3);},Scenario::Corrupt=>{let idx=28;b[idx]^=0x40;}}let mut f=File::create(output)?;f.write_all(&b)?;}
 } Ok(())}

#[cfg(test)] mod tests { use super::*; #[test] fn generated_cases_analyze(){let clean=[encode(1,1,1,b"a"),encode(2,1,2,b"b")].concat();let r=analyze(std::io::Cursor::new(clean.clone()),Config::default()).unwrap();assert_eq!(r.safe_offset,clean.len() as u64);let truncated=&clean[..clean.len()-2];assert_eq!(analyze(std::io::Cursor::new(truncated),Config::default()).unwrap().finding,wal_inspector::Finding::IncompleteTail);let mut bad=clean;bad[28]^=1;assert_eq!(analyze(std::io::Cursor::new(bad),Config::default()).unwrap().finding,wal_inspector::Finding::ChecksumFailure);}}
