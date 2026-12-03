use linker_map_attributor::{compare, parse_with_limits, Limits};
use std::{env, fs::File, io::Read, process};

fn usage() -> ! { eprintln!("usage: linker-map-attributor <map> [--compare <map>] [--top N] [--max-file-size BYTES] [--max-records COUNT] [--pretty]"); process::exit(2) }
fn number(v: Option<String>) -> usize { v.and_then(|x|x.parse().ok()).unwrap_or_else(||usage()) }
fn read(path: &str, max: usize) -> String {
    let file=File::open(path).unwrap_or_else(|e|{eprintln!("cannot read {path}: {e}");process::exit(2)});
    let mut bytes=Vec::new(); if let Err(e)=file.take(max as u64+1).read_to_end(&mut bytes) { eprintln!("cannot read {path}: {e}");process::exit(2); }
    if bytes.len()>max {eprintln!("input exceeds --max-file-size");process::exit(2)}
    String::from_utf8_lossy(&bytes).into_owned()
}
fn main() {
    let mut args=env::args().skip(1); let Some(path)=args.next() else {usage()}; let mut compare_path=None; let mut top=20; let mut limits=Limits::default(); let mut pretty=false;
    while let Some(arg)=args.next() { match arg.as_str() {"--compare"=>compare_path=args.next(),"--top"=>top=number(args.next()),"--max-file-size"=>limits.max_bytes=number(args.next()),"--max-records"=>limits.max_records=number(args.next()),"--pretty"=>pretty=true,_=>usage()} }
    let before=read(&path,limits.max_bytes); let report=parse_with_limits(&before,limits);
    let output=if let Some(second)=compare_path { let after=read(&second,limits.max_bytes); let other=parse_with_limits(&after,limits); serde_json::json!({"before":report,"after":other,"comparison":compare(&report,&other,top)}) } else {serde_json::to_value(&report).expect("serialize report")};
    let json=if pretty {serde_json::to_string_pretty(&output)} else {serde_json::to_string(&output)}.expect("serialize JSON"); println!("{json}");
    let has_errors=report.diagnostics.iter().any(|d|d.code!="unrecognized_record"); if has_errors {process::exit(1)}
}
