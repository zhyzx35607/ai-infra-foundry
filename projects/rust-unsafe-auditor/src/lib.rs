use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 2_000;
pub const MAX_FILE_BYTES: u64 = 1_048_576;

#[derive(Clone, Debug)]
pub struct Report { pub findings: Vec<Finding>, pub diagnostics: Vec<Diagnostic>, pub files_scanned: usize, pub complete: bool }
#[derive(Clone, Debug)]
pub struct Finding {
    pub rule: String, pub kind: String, pub file: String, pub line: usize, pub column: usize,
    pub end_line: usize, pub end_column: usize, pub confidence: String, pub enclosing_api: Option<String>,
    pub visibility: String, pub public_reachable: bool, pub safety_comment: Option<String>, pub message: String,
}
#[derive(Clone, Debug)]
pub struct Diagnostic { pub file: String, pub line: usize, pub column: usize, pub code: String, pub message: String }
#[derive(Clone, Debug)]
pub struct Config { pub undocumented: bool, pub public_unsafe: bool, pub exposed_blocks: bool }
impl Default for Config { fn default() -> Self { Self { undocumented: true, public_unsafe: true, exposed_blocks: true } } }

#[derive(Clone, Debug)]
struct Token { text: String, line: usize, col: usize, comment: bool }
struct FnInfo { open: usize, close: usize, name: String, public: bool }

pub fn analyze_path(path: &Path, config: &Config) -> Report {
    let mut files=Vec::new(); let mut diagnostics=Vec::new(); collect(path,&mut files,&mut diagnostics);
    files.sort(); files.dedup();
    if files.len()>MAX_FILES { diagnostics.push(diag(path,"FILE_LIMIT",format!("file count exceeds limit of {MAX_FILES}"))); files.truncate(MAX_FILES); }
    let mut findings=Vec::new(); let mut scanned=0;
    for file in files {
        match fs::metadata(&file) {
            Ok(meta) if meta.len()>MAX_FILE_BYTES => diagnostics.push(diag(&file,"SIZE_LIMIT",format!("file exceeds {MAX_FILE_BYTES} byte limit"))),
            Ok(_) => match fs::read_to_string(&file) { Ok(source)=>{scanned+=1;let(mut f,mut d)=scan_source(&file.to_string_lossy(),&source,config);findings.append(&mut f);diagnostics.append(&mut d)},Err(e)=>diagnostics.push(diag(&file,"READ_ERROR",e.to_string())) },
            Err(e)=>diagnostics.push(diag(&file,"STAT_ERROR",e.to_string())),
        }
    }
    findings.sort_by(|a,b|(&a.file,a.line,a.column,&a.rule).cmp(&(&b.file,b.line,b.column,&b.rule)));
    diagnostics.sort_by(|a,b|(&a.file,a.line,a.column,&a.code).cmp(&(&b.file,b.line,b.column,&b.code)));
    let complete=diagnostics.is_empty(); Report{findings,diagnostics,files_scanned:scanned,complete}
}
fn diag(path:&Path,code:&str,message:String)->Diagnostic { Diagnostic{file:path.to_string_lossy().replace('\\',"/"),line:1,column:1,code:code.into(),message} }
fn collect(path:&Path,files:&mut Vec<PathBuf>,ds:&mut Vec<Diagnostic>) {
    if path.is_file(){if path.extension().is_some_and(|x|x=="rs"){files.push(path.to_path_buf())}return}
    let entries=match fs::read_dir(path){Ok(x)=>x,Err(e)=>{ds.push(diag(path,"READ_DIR_ERROR",e.to_string()));return}};
    for entry in entries.flatten(){let p=entry.path();if p.is_dir(){collect(&p,files,ds)}else if p.extension().is_some_and(|x|x=="rs"){files.push(p)}}
}

fn lex(src:&str)->Result<Vec<Token>,(usize,usize,String)> {
    let b=src.as_bytes();let(mut i,mut line,mut col)=(0,1,1);let mut out=Vec::new();
    while i<b.len(){let c=b[i] as char;if c.is_whitespace(){if c=='\n'{line+=1;col=1}else{col+=1}i+=1;continue}
        let(start,sl,sc)=(i,line,col);
        if b[i..].starts_with(b"//"){i+=2;col+=2;while i<b.len()&&b[i]!=b'\n'{i+=1;col+=1}out.push(Token{text:src[start..i].into(),line:sl,col:sc,comment:true});continue}
        if b[i..].starts_with(b"/*"){i+=2;col+=2;let mut depth=1;while i<b.len()&&depth>0{if b[i..].starts_with(b"/*"){depth+=1;i+=2;col+=2}else if b[i..].starts_with(b"*/"){depth-=1;i+=2;col+=2}else{if b[i]==b'\n'{line+=1;col=1}else{col+=1}i+=1}}if depth>0{return Err((sl,sc,"unterminated block comment".into()))}out.push(Token{text:src[start..i].into(),line:sl,col:sc,comment:true});continue}
        if c=='"' {i+=1;col+=1;let mut closed=false;while i<b.len(){if b[i]==b'\\'{i=(i+2).min(b.len());col+=2}else if b[i]==b'"'{i+=1;col+=1;closed=true;break}else if b[i]==b'\n'{line+=1;col=1;i+=1}else{i+=1;col+=1}}if !closed{return Err((sl,sc,"unterminated string literal".into()))}out.push(Token{text:src[start..i].into(),line:sl,col:sc,comment:false});continue}
        if c=='\'' && i+2<b.len() && b[i+2]==b'\'' { i+=3;col+=3;out.push(Token{text:src[start..i].into(),line:sl,col:sc,comment:false});continue }
        if c.is_ascii_alphabetic()||c=='_'{i+=1;col+=1;while i<b.len()&&((b[i]as char).is_ascii_alphanumeric()||b[i]==b'_'){i+=1;col+=1}}else{i+=1;col+=1}
        out.push(Token{text:src[start..i].into(),line:sl,col:sc,comment:false});
    }Ok(out)
}

fn scan_source(file:&str,src:&str,cfg:&Config)->(Vec<Finding>,Vec<Diagnostic>){
    let tokens=match lex(src){Ok(t)=>t,Err((l,c,m))=>return(vec![],vec![Diagnostic{file:file.into(),line:l,column:c,code:"LEX_ERROR".into(),message:m}])};
    let sig:Vec<usize>=tokens.iter().enumerate().filter_map(|(i,t)|(!t.comment).then_some(i)).collect();
    let(mut pairs,mut stack,mut ds)=(vec![None;tokens.len()],Vec::<(usize,&str)>::new(),Vec::new());
    for &i in &sig{let t=tokens[i].text.as_str();if matches!(t,"{"|"("|"["){stack.push((i,t))}else if matches!(t,"}"|")"|"]"){let want=match t{"}"=>"{",")"=>"(",_=>"["};if let Some((j,o))=stack.pop(){if o==want{pairs[i]=Some(j);pairs[j]=Some(i)}else{ds.push(Diagnostic{file:file.into(),line:tokens[i].line,column:tokens[i].col,code:"PARSE_ERROR".into(),message:"mismatched delimiter".into()})}}else{ds.push(Diagnostic{file:file.into(),line:tokens[i].line,column:tokens[i].col,code:"PARSE_ERROR".into(),message:"unmatched closing delimiter".into()})}}}
    for(i,_)in stack{ds.push(Diagnostic{file:file.into(),line:tokens[i].line,column:tokens[i].col,code:"PARSE_ERROR".into(),message:"unclosed delimiter".into()})}
    let mut findings=Vec::new();
    let mut fns=Vec::new();
    for(pos,&i)in sig.iter().enumerate(){if tokens[i].text!="fn"{continue}let Some(&name_i)=sig.get(pos+1)else{continue};let mut body=None;for &j in sig.iter().skip(pos+2){if tokens[j].text==";"{break}
        if tokens[j].text=="{"{body=Some(j);break}}let Some(open)=body else{continue};let Some(close)=pairs[open]else{continue};let prefix=&sig[pos.saturating_sub(8)..pos];let boundary=prefix.iter().rposition(|&k|matches!(tokens[k].text.as_str(),";"|"}"|"{" )).map_or(0,|p|p+1);let attrs=&prefix[boundary..];let public=attrs.iter().any(|&k|tokens[k].text=="pub");let unsafe_fn=attrs.iter().any(|&k|tokens[k].text=="unsafe");fns.push(FnInfo{open,close,name:tokens[name_i].text.clone(),public});if unsafe_fn&&public&&cfg.public_unsafe{let (comment,_)=safety_comment(&tokens,i);findings.push(Finding{rule:"PUBLIC_UNSAFE_API".into(),kind:"unsafe_function".into(),file:file.into(),line:tokens[i].line,column:tokens[i].col,end_line:tokens[i].line,end_column:tokens[i].col+6,confidence:"high".into(),enclosing_api:Some(tokens[name_i].text.clone()),visibility:"public".into(),public_reachable:true,safety_comment:comment,message:"Public unsafe function expands the callable unsafe surface".into()})}}
    for &i in &sig{if tokens[i].text!="unsafe"{continue}let Some(&n)=sig.iter().find(|&&j|j>i)else{continue};
        if tokens[n].text=="fn"{continue}
        if tokens[n].text=="impl"{if let Some(&b)=sig.iter().find(|&&j|j>n&&tokens[j].text=="{"){if let Some(c)=pairs[b]{let t=&tokens[i];findings.push(Finding{rule:"UNSAFE_TRAIT_IMPL".into(),kind:"unsafe_impl".into(),file:file.into(),line:t.line,column:t.col,end_line:tokens[c].line,end_column:tokens[c].col+tokens[c].text.len(),confidence:"medium".into(),enclosing_api:None,visibility:"module".into(),public_reachable:false,safety_comment:safety_comment(&tokens,i).0,message:"Unsafe implementation requires review of trait invariants".into()})}}continue}
        if tokens[n].text!="{"{continue}let Some(close)=pairs[n]else{continue};let(comment,_)=safety_comment(&tokens,i);let en=fns.iter().filter(|f|f.open<i&&f.close>close).min_by_key(|f|f.close-f.open);let api=en.map(|f|f.name.clone());let public=en.is_some_and(|f|f.public);
        if cfg.undocumented&&comment.is_none(){findings.push(make_finding(file,&tokens[i],&tokens[close],"UNDOCUMENTED_UNSAFE","unsafe_block",api.clone(),public,comment.clone(),"Unsafe block has no nearby safety comment"))}
        if cfg.exposed_blocks&&public{findings.push(make_finding(file,&tokens[i],&tokens[close],"UNSAFE_IN_PUBLIC_API","unsafe_block",api,public,comment,"Unsafe block is inside a public function"))}
    }
    for(pos,&i)in sig.iter().enumerate(){if tokens[i].text=="macro_rules"{if let Some(&b)=sig.iter().skip(pos+1).find(|&&j|tokens[j].text=="{"){if let Some(c)=pairs[b]{ds.push(Diagnostic{file:file.into(),line:tokens[i].line,column:tokens[i].col,code:"MACRO_UNEXPANDED".into(),message:format!("macro_rules! body at lines {}-{} was not expanded",tokens[i].line,tokens[c].line)})}}}}
    (findings,ds)
}
fn safety_comment(tokens:&[Token],at:usize)->(Option<String>,Option<usize>){let Some((i,t))=tokens.iter().enumerate().take(at).rfind(|(_,t)|t.comment)else{return(None,None)};let gaps=tokens.iter().skip(i+1).take(at-i-1).filter(|x|!x.comment).count();let s=t.text.trim_start_matches('/').trim_start_matches('*').trim_end_matches('/').trim_end_matches('*').trim();if gaps<=2&&s.to_ascii_lowercase().contains("safety"){(Some(s.into()),Some(i))}else{(None,None)}}
#[allow(clippy::too_many_arguments)]
fn make_finding(file:&str,a:&Token,b:&Token,rule:&str,kind:&str,api:Option<String>,public:bool,comment:Option<String>,message:&str)->Finding{Finding{rule:rule.into(),kind:kind.into(),file:file.into(),line:a.line,column:a.col,end_line:b.line,end_column:b.col+b.text.len(),confidence:"high".into(),enclosing_api:api,visibility:if public{"public"}else{"private"}.into(),public_reachable:public,safety_comment:comment,message:message.into()}}
pub fn json(report:&Report)->Result<String,std::convert::Infallible>{
    let mut out=String::from("{\n  \"files_scanned\": ");out.push_str(&report.files_scanned.to_string());out.push_str(",\n  \"complete\": ");out.push_str(if report.complete{"true"}else{"false"});out.push_str(",\n  \"findings\": [");
    for(i,f)in report.findings.iter().enumerate(){if i>0{out.push(',')}out.push_str("\n    {");let fields=[("rule",f.rule.as_str()),("kind",f.kind.as_str()),("file",f.file.as_str()),("confidence",f.confidence.as_str()),("visibility",f.visibility.as_str()),("message",f.message.as_str())];for(j,(key,value))in fields.iter().enumerate(){if j>0{out.push(',')}out.push_str(&format!("\n      {}: {}",quote(key),quote(value)))}out.push_str(&format!(",\n      \"line\": {}, \"column\": {}, \"end_line\": {}, \"end_column\": {}, \"public_reachable\": {},\n      \"enclosing_api\": {}, \"safety_comment\": {}\n    }}",f.line,f.column,f.end_line,f.end_column,f.public_reachable,f.enclosing_api.as_deref().map(quote).unwrap_or_else(||"null".into()),f.safety_comment.as_deref().map(quote).unwrap_or_else(||"null".into())))}
    if !report.findings.is_empty(){out.push('\n')}out.push_str("  ],\n  \"diagnostics\": [");for(i,d)in report.diagnostics.iter().enumerate(){if i>0{out.push(',')}out.push_str(&format!("\n    {{\"file\": {}, \"line\": {}, \"column\": {}, \"code\": {}, \"message\": {}}}",quote(&d.file),d.line,d.column,quote(&d.code),quote(&d.message)))}if !report.diagnostics.is_empty(){out.push('\n')}out.push_str("  ]\n}\n");Ok(out)
}
fn quote(s:&str)->String{let mut out=String::from("\"");for c in s.chars(){match c{'"'=>out.push_str("\\\""),'\\'=>out.push_str("\\\\"),'\n'=>out.push_str("\\n"),'\r'=>out.push_str("\\r"),'\t'=>out.push_str("\\t"),c if c<' '=>out.push_str(&format!("\\u{:04x}",c as u32)),c=>out.push(c)}}out.push('"');out}
pub fn text(report:&Report)->String{let mut s=String::new();for f in &report.findings{s.push_str(&format!("{}:{}:{}: {} [{}] {} ({}, {})\n",f.file,f.line,f.column,f.rule,f.confidence,f.message,f.visibility,f.enclosing_api.as_deref().unwrap_or("module")))}for d in &report.diagnostics{s.push_str(&format!("{}:{}:{}: diagnostic {}: {}\n",d.file,d.line,d.column,d.code,d.message))}s.push_str(&format!("{} files scanned, {} finding(s), {} diagnostic(s)\n",report.files_scanned,report.findings.len(),report.diagnostics.len()));s}
