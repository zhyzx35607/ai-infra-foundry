use wasm_replay_auditor::{analyze,compare,parse_trace,Call,Import,Limits};
use serde_json::json;
#[test] fn trace_limits_and_replay_divergence(){
 let raw=b"{\"module\":\"env\",\"name\":\"clock_now\",\"args\":[],\"result\":1,\"offset\":8}\n";
 let calls=parse_trace(&raw[..],Limits::default()).unwrap();
 let imports=vec![Import{module:"env".into(),name:"clock_now".into(),seeded:false}];
 assert_eq!(analyze(&imports,&calls).findings[0].code,"NONDETERMINISTIC_IMPORT");
 let mut changed=calls.clone(); changed[0].result=json!(2);
 assert_eq!(compare(&calls,&changed).unwrap().position,Some(0));
 assert!(parse_trace(&raw[..],Limits{bytes:4,..Limits::default()}).unwrap_err().contains("resource_limit_bytes"));
 assert!(parse_trace(&b"bad\n"[..],Limits::default()).is_err());
}
#[test] fn reordered_calls_report_first_position(){let c=|name:&str,offset|Call{module:"env".into(),name:name.into(),args:json!([]),result:json!(null),offset};assert_eq!(compare(&[c("a",1),c("b",2)],&[c("b",9),c("a",10)]).unwrap().position,Some(0));}
