use clap::{Parser, Subcommand};
use content_defined_binary_delta::{plan, ChunkConfig, Patch};
use std::{fs, io::{self, Write}, path::PathBuf};

#[derive(Parser)]
#[command(about="Create and apply bounded content-defined binary deltas")]
struct Args { #[command(subcommand)] command: Command }
#[derive(Subcommand)]enum Command{
    Create{source:PathBuf,target:PathBuf,patch:PathBuf,#[arg(long,default_value_t=2048)]min:usize,#[arg(long,default_value_t=8192)]target_chunk:usize,#[arg(long,default_value_t=32768)]max:usize},
    Apply{source:PathBuf,patch:PathBuf,output:PathBuf,#[arg(long,default_value_t=1_073_741_824)]max_output:usize},
    Synthetic{output:PathBuf,#[arg(long,default_value_t=1_048_576)]size:usize,#[arg(long,default_value_t=7)]seed:u64},
}
fn run()->Result<(),Box<dyn std::error::Error>>{match Args::parse().command{
 Command::Create{source,target,patch,min,target_chunk,max}=>{let s=fs::read(source)?;let t=fs::read(target)?;let p=plan(&s,&t,ChunkConfig{min,target:target_chunk,max})?;let bytes=p.encode()?;let copies=p.ops.iter().filter(|x|matches!(x,content_defined_binary_delta::Op::Copy{..})).count();let literals=p.ops.iter().filter(|x|matches!(x,content_defined_binary_delta::Op::Literal(_))).count();fs::write(&patch,&bytes)?;eprintln!("source={} target={} patch={} copy_ops={} literal_ops={} savings={:.1}%",s.len(),t.len(),bytes.len(),copies,literals,if t.is_empty(){0.0}else{100.0*(1.0-bytes.len() as f64/t.len() as f64)});},
 Command::Apply{source,patch,output,max_output}=>{let s=fs::read(source)?;let encoded=fs::read(patch)?;let p=Patch::decode(&encoded,max_output as u64)?;let bytes=p.apply(&s,max_output)?;fs::write(output,&bytes)?;eprintln!("applied {} bytes",bytes.len());},
 Command::Synthetic{output,size,seed}=>{let mut x=seed;let mut out=vec![0u8;size];for b in &mut out{x^=x<<13;x^=x>>7;x^=x<<17;*b=(x>>24) as u8;}io::BufWriter::new(fs::File::create(output)?).write_all(&out)?;eprintln!("generated {} bytes with seed {}",size,seed);}
}Ok(())}
fn main(){if let Err(e)=run(){eprintln!("error: {e}");std::process::exit(2)}}
