use clap::{Parser,Subcommand};
use grammar_fuzzer::{Corpus,Grammar,Rng,minimize};
use std::{collections::BTreeSet,fs,io::Write,path::PathBuf,process::{Command,Stdio},time::Instant};

#[derive(Parser)] #[command(about="Deterministic grammar-aware coverage fuzzer")]
struct Cli { #[command(subcommand)] command:Cmd }
#[derive(Subcommand)] enum Cmd {
    Run { #[arg(long)] grammar:PathBuf, #[arg(long)] target:PathBuf, #[arg(long,default_value="100")] iterations:usize, #[arg(long,default_value="1")] seed:u64, #[arg(long,default_value="8")] depth:usize, #[arg(long,default_value="4096")] max_bytes:usize, #[arg(long,default_value="findings")] out:PathBuf },
    Demo { #[arg(long,default_value="100")] iterations:usize, #[arg(long,default_value="1")] seed:u64, #[arg(long,default_value="demo-corpus")] out:PathBuf },
    Bench { #[arg(long,default_value="10000")] iterations:usize, #[arg(long,default_value="1")] seed:u64 },
}
fn hash(bytes:&[u8])->u64 { let mut h=0xcbf29ce484222325u64; for b in bytes {h^=*b as u64;h=h.wrapping_mul(0x100000001b3);} h }
fn signal(s:&str)->BTreeSet<u64>{let mut c=BTreeSet::new(); for (i,b) in s.bytes().enumerate(){c.insert(((i as u64)<<8)|b as u64);} c.insert(0x10000+s.len() as u64); c}
fn target(path:&PathBuf,input:&str)->std::io::Result<(i32,String)>{let mut child=Command::new(path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?; child.stdin.take().unwrap().write_all(input.as_bytes())?; let out=child.wait_with_output()?; Ok((out.status.code().unwrap_or(-1),String::from_utf8_lossy(&out.stdout).into_owned()))}
fn campaign(grammar:&Grammar,iterations:usize,seed:u64,depth:usize,max_bytes:usize,out:&PathBuf,target_path:Option<&PathBuf>)->Result<(usize,usize,u64),Box<dyn std::error::Error>>{
    fs::create_dir_all(out)?; let mut corpus=Corpus::default(); let mut rng=Rng::new(seed); let mut findings=0; let start=Instant::now();
    for i in 0..iterations { let input=if let Some(parent)=corpus.pick(&mut rng){grammar.mutate(&parent,rng.next_u64(),depth,max_bytes)}else{grammar.generate(rng.next_u64(),depth,max_bytes)?}; let (cov,failure)=if let Some(path)=target_path {let (status,stdout)=target(path,&input)?;(signal(&stdout),status!=0)}else{(signal(&input),input.contains("BAD"))}; corpus.schedule(input.clone(),cov.clone());
      if failure {findings+=1;let reduced=minimize(&input,|candidate|target_path.and_then(|p|target(p,candidate).ok()).map_or(candidate.contains("BAD"),|(s,_)|s!=0));let stem=format!("finding-{i:06}-{:016x}",hash(reduced.as_bytes()));fs::write(out.join(format!("{stem}.input")),&reduced)?;fs::write(out.join(format!("{stem}.json")),serde_json::json!({"seed":seed,"iteration":i,"input_hash":format!("{:016x}",hash(reduced.as_bytes())),"coverage":cov.iter().map(|x|format!("{x:016x}")).collect::<Vec<_>>() }).to_string())?;}
    }
    for (i,e) in corpus.entries.iter().enumerate(){fs::write(out.join(format!("corpus-{i:06}-{:016x}.input",hash(e.input.as_bytes()))),&e.input)?;}
    Ok((corpus.entries.len(),findings,(iterations as f64/start.elapsed().as_secs_f64()) as u64))
}
fn demo_grammar()-> &'static str {r#"{"start":"value","rules":{"value":{"type":"sequence","items":[{"type":"terminal","value":"{"},{"type":"alternative","choices":[{"type":"terminal","value":"OK"},{"type":"terminal","value":"BAD"}]},{"type":"terminal","value":"}"}]}}}"#}
fn main()->Result<(),Box<dyn std::error::Error>>{let cli=Cli::parse();match cli.command{
 Cmd::Run{grammar,target,iterations,seed,depth,max_bytes,out}=>{let g=Grammar::parse(&fs::read_to_string(grammar)?)?;let (corpus,findings,eps)=campaign(&g,iterations,seed,depth,max_bytes,&out,Some(&target))?;println!("executions={iterations} corpus={corpus} findings={findings} exec_per_second={eps}");},
 Cmd::Demo{iterations,seed,out}=>{let g=Grammar::parse(demo_grammar())?;let (corpus,findings,eps)=campaign(&g,iterations,seed,8,4096,&out,None)?;println!("executions={iterations} corpus={corpus} findings={findings} exec_per_second={eps}");},
 Cmd::Bench{iterations,seed}=>{let g=Grammar::parse(demo_grammar())?;let t=Instant::now();let mut coverage=BTreeSet::new();for i in 0..iterations{let s=g.generate(seed.wrapping_add(i as u64),8,4096)?;coverage.extend(signal(&s));}let elapsed=t.elapsed().as_secs_f64();println!("executions={iterations} exec_per_second={:.0} branch_signals={} corpus_growth={}",iterations as f64/elapsed,coverage.len(),iterations);}
}Ok(())}
