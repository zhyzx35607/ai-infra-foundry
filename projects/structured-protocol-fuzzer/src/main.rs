use clap::{Parser,Subcommand};
use serde::{Deserialize,Serialize};
use std::{fs,io::{Read,Write},net::{SocketAddr,TcpStream},path::PathBuf,process::{Command,Stdio},thread,time::Duration};
use structured_protocol_fuzzer::{minimize,Grammar,Sequence};

#[derive(Parser)] #[command(about="Deterministic stateful protocol fuzzer")]
struct Cli { #[command(subcommand)] command:CommandKind }
#[derive(Subcommand)] enum CommandKind {
    Run { #[arg(long)] grammar:PathBuf, #[arg(long)] harness:PathBuf, #[arg(long)] out:PathBuf, #[arg(long,default_value_t=100)] cases:usize, #[arg(long,default_value_t=1)] seed:u64, #[arg(long,default_value_t=8)] steps:usize, #[arg(long,default_value_t=65536)] max_bytes:usize, #[arg(long,default_value_t=2000)] timeout_ms:u64 },
    Replay { #[arg(long)] corpus:PathBuf, #[arg(long)] harness:PathBuf, #[arg(long,default_value_t=2000)] timeout_ms:u64 },
    Tcp { #[arg(long)] grammar:PathBuf, #[arg(long)] address:SocketAddr, #[arg(long,default_value_t=1)] seed:u64, #[arg(long,default_value_t=8)] steps:usize, #[arg(long,default_value_t=65536)] max_bytes:usize, #[arg(long,default_value_t=2000)] timeout_ms:u64 },
    Campaign,
}
#[derive(Serialize,Deserialize)] struct Finding {version:u32,seed:u64,case:usize,harness:String,signature:String,sequence:Sequence}
fn signature(output:&[u8])->String {let mut hash=0xcbf29ce484222325u64;for b in output{hash=(hash^u64::from(*b)).wrapping_mul(0x100000001b3);}format!("{:016x}",hash)}
fn subprocess(path:&PathBuf, sequence:&Sequence, timeout:Duration, limit:usize)->Result<Vec<u8>,String>{
    let mut command=Command::new(path);
    #[cfg(unix)]
    if path.extension().is_some_and(|extension|extension=="sh") { command=Command::new("sh"); command.arg(path); }
    let mut child=command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e|e.to_string())?;
    let mut input=Vec::new();for m in &sequence.messages{input.extend_from_slice(m.request.as_bytes());input.push(b'\n');}if input.len()>limit{let _=child.kill();return Err("input byte limit exceeded".into());}
    child.stdin.take().ok_or("missing stdin")?.write_all(&input).map_err(|e|e.to_string())?;
    let start=std::time::Instant::now();while child.try_wait().map_err(|e|e.to_string())?.is_none(){if start.elapsed()>timeout{let _=child.kill();let _=child.wait();return Err("harness timed out".into());}thread::sleep(Duration::from_millis(2));}
    let output=child.wait_with_output().map_err(|e|e.to_string())?;
    if output.stdout.len()>limit{return Err("output byte limit exceeded".into());}
    if !output.status.success(){Err(format!("exit:{}:{}",output.status.code().unwrap_or(-1),signature(&output.stdout)))}else{Ok(output.stdout)}
}
fn protocol_failure(path:&PathBuf,sequence:&Sequence,timeout:Duration,limit:usize)->Result<bool,String>{
    let output=match subprocess(path,sequence,timeout,limit){Ok(output)=>output,Err(error) if error.starts_with("exit:")=>return Ok(true),Err(error)=>return Err(error)};
    let responses:Vec<_>=output.split(|byte|*byte==b'\n').filter(|line|!line.is_empty()).collect();
    Ok(sequence.messages.iter().zip(responses).any(|(message,response)|response!=message.expected_response.as_bytes()))
}
fn tcp(addr:SocketAddr, sequence:&Sequence, timeout:Duration, limit:usize)->Result<Vec<u8>,String>{
    let mut stream=TcpStream::connect_timeout(&addr,timeout).map_err(|e|e.to_string())?;stream.set_read_timeout(Some(timeout)).map_err(|e|e.to_string())?;stream.set_write_timeout(Some(timeout)).map_err(|e|e.to_string())?;let mut out=Vec::new();
    for message in &sequence.messages {let bytes=message.request.as_bytes();if bytes.len()>limit||out.len()+bytes.len()>limit{return Err("session byte limit exceeded".into());}stream.write_all(&(bytes.len() as u32).to_be_bytes()).and_then(|_|stream.write_all(bytes)).map_err(|e|e.to_string())?;let mut header=[0;4];stream.read_exact(&mut header).map_err(|e|e.to_string())?;let n=u32::from_be_bytes(header) as usize;if n>limit||out.len()+n>limit{return Err("response byte limit exceeded".into());}let start=out.len();out.resize(start+n,0);stream.read_exact(&mut out[start..]).map_err(|e|e.to_string())?;}
    Ok(out)
}
fn run()->Result<(),Box<dyn std::error::Error>>{match Cli::parse().command{
    CommandKind::Run{grammar,harness,out,cases,seed,steps,max_bytes,timeout_ms}=>{let grammar=Grammar::parse(&fs::read_to_string(grammar)?)?;fs::create_dir_all(&out)?;for case in 0..cases{let s=grammar.generate(seed.wrapping_add(case as u64),steps,max_bytes)?;let result=subprocess(&harness,&s,Duration::from_millis(timeout_ms),max_bytes);if let Err(error)=result{let reduced=minimize(&s,|candidate|subprocess(&harness,candidate,Duration::from_millis(timeout_ms),max_bytes).is_err());let finding=Finding{version:1,seed,case,harness:harness.display().to_string(),signature:error,sequence:reduced};let name=format!("finding-{case:06}.json");fs::write(out.join(name),serde_json::to_vec_pretty(&finding)?)?;}}},
    CommandKind::Replay{corpus,harness,timeout_ms}=>{let finding:Finding=serde_json::from_slice(&fs::read(corpus)?)?;let result=subprocess(&harness,&finding.sequence,Duration::from_millis(timeout_ms),usize::MAX);println!("reproduced={} signature={}",result.is_err(),finding.signature);},
    CommandKind::Tcp{grammar,address,seed,steps,max_bytes,timeout_ms}=>{let grammar=Grammar::parse(&fs::read_to_string(grammar)?)?;let sequence=grammar.generate(seed,steps,max_bytes)?;let response=tcp(address,&sequence,Duration::from_millis(timeout_ms),max_bytes).map_err(std::io::Error::other)?;std::io::stdout().write_all(&response)?;},
    CommandKind::Campaign=>{let root=PathBuf::from(env!("CARGO_MANIFEST_DIR"));let grammar=Grammar::parse(&fs::read_to_string(root.join("fixtures/protocol.json"))?)?;let out=root.join("fixtures/campaign-output");let harness=root.join("fixtures/faulty-harness.sh");let mut results=Vec::new();for _ in 0..2{let _=fs::remove_dir_all(&out);fs::create_dir_all(&out)?;for case in 0..64{let mut sequence=grammar.generate(0x144u64+case,6,4096)?;let ping=sequence.messages.iter_mut().find(|m|m.transition=="ping").ok_or("seed did not reach ping")?;ping.request="PING\0".into();if protocol_failure(&harness,&sequence,Duration::from_secs(1),4096)?{let reduced=minimize(&sequence,|s|protocol_failure(&harness,s,Duration::from_secs(1),4096).unwrap_or(false));let finding=Finding{version:1,seed:0x144,case:case as usize,harness:"fixtures/faulty-harness.sh".into(),signature:"response-mismatch".into(),sequence:reduced};fs::write(out.join(format!("finding-{case:06}.json")),serde_json::to_vec_pretty(&finding)?)?;}}let corpus=fs::read_dir(&out)?.map(|e|fs::read(e.unwrap().path()).unwrap()).collect::<Vec<_>>();results.push(corpus);}if results[0]!=results[1]||results[0].is_empty(){return Err("campaign was not reproducible or detected no failure".into());}let finding:Finding=serde_json::from_slice(&results[0][0])?;let replay=protocol_failure(&harness,&finding.sequence,Duration::from_secs(1),4096)?;if !replay||finding.sequence.messages.len()!=1{return Err("replay or minimization verification failed".into());}println!("cases=64 findings={} replay=true minimized_messages={}",results[0].len(),finding.sequence.messages.len());},
}Ok(())}
fn main(){if let Err(error)=run(){eprintln!("error: {error}");std::process::exit(1);}}
