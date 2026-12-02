use protobuf_rpc_dispatch_compiler::{compile, Error, Limits};

fn varint(mut n: usize) -> Vec<u8> { let mut out=Vec::new(); while n>=128 { out.push((n as u8)|0x80); n>>=7; } out.push(n as u8); out }
fn field(number:u8, data:&[u8])->Vec<u8>{let mut v=vec![(number<<3)|2];v.extend(varint(data.len()));v.extend(data);v}
fn text_field(number:u8,s:&str)->Vec<u8>{field(number,s.as_bytes())}
fn fixture()->Vec<u8>{
    let request=text_field(1,"Request"); let response=text_field(1,"Response");
    let mut stream=vec![0x28,1,0x30,1];
    stream.extend(text_field(1,"Watch")); stream.extend(text_field(2,".demo.Request")); stream.extend(text_field(3,".demo.Response"));
    let mut unary=Vec::new(); unary.extend(text_field(1,"Get")); unary.extend(text_field(2,".demo.Request")); unary.extend(text_field(3,".demo.Response"));
    let mut service=text_field(1,"Echo"); service.extend(field(2,&unary)); service.extend(field(2,&stream));
    let mut file=text_field(2,"demo"); file.extend(field(4,&request)); file.extend(field(4,&response)); file.extend(field(6,&service));
    field(1,&file)
}

#[test]
fn checked_in_fixture_emits_stable_paths_types_and_streaming_modes(){
    let bytes=include_bytes!("fixtures/minimal.pb"); let result=compile(bytes,Limits::default()).unwrap();
    assert_eq!(result.methods.len(),2);
    assert_eq!(result.methods[0].path,"/demo.Echo/Get");
    assert!(!result.methods[0].client_streaming && !result.methods[0].server_streaming);
    assert_eq!(result.methods[1].path,"/demo.Echo/Watch");
    assert!(result.methods[1].client_streaming && result.methods[1].server_streaming);
    assert_eq!(result.methods[0].input_type,".demo.Request");
    assert_eq!(serde_json::to_string(&result).unwrap(),r#"{"methods":[{"path":"/demo.Echo/Get","input_type":".demo.Request","output_type":".demo.Response","client_streaming":false,"server_streaming":false},{"path":"/demo.Echo/Watch","input_type":".demo.Request","output_type":".demo.Response","client_streaming":true,"server_streaming":true}],"diagnostics":[]}"#);
    assert_eq!(result,compile(bytes,Limits::default()).unwrap());
}

#[test]
fn malformed_duplicates_unresolved_and_limits_are_reported(){
    assert!(matches!(compile(&[0x0a,0x05,0x12],Limits::default()),Err(Error::Truncated(_))));
    let mut duplicate=fixture(); duplicate.extend(fixture());
    let report=compile(&duplicate,Limits::default()).unwrap();
    assert!(report.diagnostics.iter().any(|d|d.code=="duplicate_symbol"));
    assert!(report.diagnostics.iter().any(|d|d.code=="duplicate_path"));
    let mut bad=fixture(); let needle=b".demo.Request"; let pos=bad.windows(needle.len()).position(|w|w==needle).unwrap(); bad[pos+6]=b'X';
    assert!(compile(&bad,Limits::default()).unwrap().diagnostics.iter().any(|d|d.code=="unresolved_type"));
    let limits=Limits { max_bytes:1, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("bytes"))));
    let limits=Limits { max_methods:1, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("methods"))));
    let limits=Limits { max_files:0, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("files"))));
    let limits=Limits { max_services:0, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("services"))));
    let limits=Limits { max_messages:0, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("messages"))));
    let limits=Limits { max_depth:0, ..Limits::default() }; assert!(matches!(compile(&fixture(),limits),Err(Error::Limit("nesting depth"))));
}
