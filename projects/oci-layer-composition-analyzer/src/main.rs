use oci_layer_composition_analyzer::{analyze,Limits};
use std::path::PathBuf;
fn main(){
 let mut args=std::env::args().skip(1);let mut layout=None;let mut limits=Limits::default();let mut compare=None;
 while let Some(a)=args.next(){match a.as_str(){"--layout"=>layout=args.next().map(PathBuf::from),"--max-metadata-bytes"=>limits.max_metadata_bytes=parse(args.next(),"--max-metadata-bytes"),"--max-images"=>limits.max_images=parse(args.next(),"--max-images"),"--max-layers"=>limits.max_layers=parse(args.next(),"--max-layers"),"--compare"=>{let from=args.next().unwrap_or_else(||usage());let to=args.next().unwrap_or_else(||usage());compare=Some((from,to));},"--help"|"-h"=>usage(),_=>usage()}}
 let Some(layout)=layout else{usage()};match analyze(&layout,&limits,compare.as_ref().map(|(a,b)|(a.as_str(),b.as_str()))){Ok(r)=>println!("{}",serde_json::to_string_pretty(&r).unwrap()),Err(e)=>{eprintln!("oci-layer-composition-analyzer: {e}");std::process::exit(2)}}
}
fn parse<T:std::str::FromStr>(s:Option<String>,flag:&str)->T{s.and_then(|v|v.parse().ok()).unwrap_or_else(||{eprintln!("invalid or missing value for {flag}");std::process::exit(2)})}
fn usage()->!{eprintln!("usage: oci-layer-composition-analyzer --layout PATH [--max-metadata-bytes N] [--max-images N] [--max-layers N] [--compare FROM TO]");std::process::exit(2)}
