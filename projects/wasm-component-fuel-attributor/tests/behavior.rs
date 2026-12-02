use wasm_component_fuel_attributor::{analyze, CostModel, Limits};
fn section(id:u8,p:&[u8],out:&mut Vec<u8>){out.push(id);out.push(p.len() as u8);out.extend(p)}
fn module(import:bool, bodies:&[Vec<u8>], exports:&[(u8,&str)]) -> Vec<u8> {
    let mut m=b"\0asm\x01\0\0\0".to_vec(); section(1,&[1,0x60,0,0],&mut m);
    if import { section(2,&[1,3,b'e',b'n',b'v',4,b'h',b'o',b's',b't',0,0],&mut m); }
    let n=bodies.len(); if n>0 { let mut s=vec![n as u8];s.extend(std::iter::repeat_n(0,n));section(3,&s,&mut m); }
    if !exports.is_empty(){let mut p=vec![exports.len() as u8];for (i,name) in exports {p.push(name.len() as u8);p.extend(name.as_bytes());p.extend([0,*i]);}section(7,&p,&mut m);}
    if !bodies.is_empty(){let mut p=vec![bodies.len() as u8];for b in bodies {p.push(b.len() as u8);p.extend(b);}section(10,&p,&mut m);}
    m
}
#[test]
fn direct_and_imported_costs_are_attributed_per_export_deterministically(){
    // imported function 0, defined function 1 calls it, export roots function 1
    let m=module(true,&[vec![0,0x10,0,0x0b]],&[(1,"run")]); let report=analyze(&m,&CostModel::default(),&Limits::default()).unwrap();
    assert_eq!(report.exports[0].fuel,Some(104)); assert_eq!(report.functions[0].reachable_exports,vec!["run"]);
    assert_eq!(serde_json::to_string(&report).unwrap(),serde_json::to_string(&analyze(&m,&CostModel::default(),&Limits::default()).unwrap()).unwrap());
}
#[test]
fn recursion_and_indirect_calls_are_explicit_unknowns(){
    let recursive=module(false,&[vec![0,0x10,0,0x0b]],&[(0,"loop")]); let r=analyze(&recursive,&CostModel::default(),&Limits::default()).unwrap(); assert_eq!(r.exports[0].fuel,None);assert!(r.exports[0].diagnostics.iter().any(|d|d.code=="recursion"));
    let indirect=module(false,&[vec![0,0x11,0,0,0x0b]],&[(0,"dynamic")]);let r=analyze(&indirect,&CostModel::default(),&Limits::default()).unwrap();assert_eq!(r.exports[0].fuel,None);assert!(r.exports[0].diagnostics.iter().any(|d|d.code=="indirect_call"));
}
#[test]
fn malformed_body_is_rejected(){let m=module(false,&[vec![0,0x10]],&[(0,"bad")]);assert!(analyze(&m,&CostModel::default(),&Limits::default()).unwrap_err().contains("malformed/unsupported function"));}
