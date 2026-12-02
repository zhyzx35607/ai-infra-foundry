use clap::Parser;
use std::{path::PathBuf, process::ExitCode};
use wasm_snapshot_compat_inspector::{compare, read_manifest, InspectError, Status};

#[derive(Parser)]
#[command(about="Compare a WebAssembly snapshot manifest with a target runtime manifest")]
struct Args {
    snapshot: PathBuf,
    target: PathBuf,
    #[arg(long, default_value_t=1_048_576)]
    max_bytes: usize,
    /// Treat safe configuration drift as a non-zero result.
    #[arg(long)]
    strict: bool,
}
fn main()->ExitCode {
    let args=Args::parse();
    let result=read_manifest(&args.snapshot,args.max_bytes).and_then(|s|read_manifest(&args.target,args.max_bytes).map(|t|(s,t)));
    match result {
        Err(e)=>{ println!("{{\"error\":{{\"code\":\"{}\",\"message\":{}}}}}",code(&e),serde_json::to_string(&e.to_string()).unwrap()); ExitCode::from(2) },
        Ok((s,t))=>{ let report=compare(&s,&t); let exit=match report.status {Status::Compatible=>0,Status::CompatibleWithDrift if args.strict=>1,Status::CompatibleWithDrift=>0,Status::Incompatible=>3}; println!("{}",serde_json::to_string(&report).unwrap()); ExitCode::from(exit) }
    }
}
fn code(e:&InspectError)->&'static str { match e {InspectError::TooLarge=>"input_too_large",InspectError::Json(_)=>"invalid_json",InspectError::Invalid(_)=>"invalid_manifest",InspectError::Io(_)=>"io_error"} }
