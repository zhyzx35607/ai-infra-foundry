use std::{fs, path::PathBuf};
use wasm_component_fuel_attributor::{analyze, CostModel, Limits};

struct Args {
    module: PathBuf,
    costs: Option<PathBuf>,
    pretty: bool,
}
fn main() {
    let mut args=std::env::args().skip(1);
    let mut module=None; let mut costs=None; let mut pretty=false;
    while let Some(arg)=args.next() { match arg.as_str() { "--costs"=>costs=args.next().map(PathBuf::from), "--pretty"=>pretty=true, "-h"|"--help"=>{println!("Usage: wasm-component-fuel-attributor MODULE.wasm [--costs MODEL.json] [--pretty]\nAttribute configurable fuel estimates across exported WebAssembly call graphs.");return}, _ if arg.starts_with('-')=>{eprintln!("unknown option {arg}");std::process::exit(2)}, _ if module.is_none()=>module=Some(PathBuf::from(arg)), _=>{eprintln!("unexpected extra positional argument");std::process::exit(2)} } }
    let Some(module)=module else { eprintln!("usage: wasm-component-fuel-attributor MODULE.wasm [--costs MODEL.json] [--pretty]"); std::process::exit(2) };
    let args=Args{module,costs,pretty};
    let bytes=fs::read(&args.module).unwrap_or_else(|e|{eprintln!("cannot read module: {e}");std::process::exit(2)});
    let model=args.costs.map(|p|fs::read(p).unwrap_or_else(|e|{eprintln!("cannot read cost model: {e}");std::process::exit(2)})).map(|b|serde_json::from_slice::<CostModel>(&b).unwrap_or_else(|e|{eprintln!("invalid cost model JSON: {e}");std::process::exit(2)})).unwrap_or_default();
    match analyze(&bytes,&model,&Limits::default()) { Ok(report)=>{let result=if args.pretty{serde_json::to_string_pretty(&report)}else{serde_json::to_string(&report)}.expect("serializing report");println!("{result}");},Err(e)=>{eprintln!("analysis error: {e}");std::process::exit(1)} }
}
