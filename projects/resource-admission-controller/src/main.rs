use resource_admission_controller::{replay, Config, Record};
use std::{fs, io::{self, BufRead}};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut config_path=None; let mut trace_path=None; let mut output_path=None;
    let mut args=std::env::args().skip(1);
    while let Some(arg)=args.next() { let value=args.next().ok_or("missing option value")?; match arg.as_str() { "--config"=>config_path=Some(value), "--trace"=>trace_path=Some(value), "--output"=>output_path=Some(value), _=>return Err(format!("unknown option {arg}").into()) } }
    let config_path=config_path.ok_or("required option: --config PATH")?;
    let config: Config=serde_json::from_str(&fs::read_to_string(config_path)?)?;
    let records: Vec<Record> = if let Some(path)=trace_path {
        fs::read_to_string(path)?.lines().enumerate().filter(|(_,line)| !line.trim().is_empty()).map(|(i,line)| serde_json::from_str(line).map_err(|e| format!("trace line {}: {e}",i+1))).collect::<Result<_,_>>()?
    } else {
        io::stdin().lock().lines().enumerate().filter_map(|(i,line)| match line { Ok(v) if v.trim().is_empty()=>None, Ok(v)=>Some(serde_json::from_str(&v).map_err(|e| format!("trace line {}: {e}",i+1))), Err(e)=>Some(Err(e.to_string())) }).collect::<Result<_,_>>()?
    };
    let report=replay(config,records)?;
    let output=serde_json::to_string_pretty(&report)?;
    if let Some(path)=output_path { fs::write(path,output)?; } else { println!("{output}"); }
    Ok(())
}
