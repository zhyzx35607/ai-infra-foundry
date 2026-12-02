use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_files: usize,
    pub max_services: usize,
    pub max_methods: usize,
    pub max_messages: usize,
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_bytes: 16 * 1024 * 1024, max_files: 4096, max_services: 100_000, max_methods: 1_000_000, max_messages: 1_000_000, max_depth: 64 }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic { pub code: String, pub subject: String, pub message: String }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Method {
    pub path: String,
    pub input_type: String,
    pub output_type: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Manifest { pub methods: Vec<Method>, pub diagnostics: Vec<Diagnostic> }

#[derive(Debug, PartialEq, Eq)]
pub enum Error { Limit(&'static str), Truncated(usize), Invalid { offset: usize, reason: &'static str } }

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit(k) => write!(f, "{k} limit exceeded"),
            Self::Truncated(o) => write!(f, "truncated protobuf data at byte {o}"),
            Self::Invalid { offset, reason } => write!(f, "invalid protobuf data at byte {offset}: {reason}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy)]
struct Field<'a> { number: u32, wire: u8, value: Value<'a>, offset: usize }
#[derive(Clone, Copy)]
enum Value<'a> { Varint(u64), Bytes(&'a [u8]) }

struct Decoder<'a> { data: &'a [u8], pos: usize }
impl<'a> Decoder<'a> {
    fn varint(&mut self) -> Result<u64, Error> {
        let start = self.pos;
        let mut n = 0u64;
        for i in 0..10 {
            let b = *self.data.get(self.pos).ok_or(Error::Truncated(self.pos))?;
            self.pos += 1;
            if i == 9 && b > 1 { return Err(Error::Invalid { offset: start, reason: "varint overflow" }); }
            n |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 { return Ok(n); }
        }
        Err(Error::Invalid { offset: start, reason: "varint overflow" })
    }
    fn next(&mut self) -> Result<Option<Field<'a>>, Error> {
        if self.pos == self.data.len() { return Ok(None); }
        let offset = self.pos;
        let tag = self.varint()?;
        let number = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        if number == 0 { return Err(Error::Invalid { offset, reason: "field number zero" }); }
        let value = match wire {
            0 => Value::Varint(self.varint()?),
            1 => { let end = self.pos.checked_add(8).ok_or(Error::Truncated(self.pos))?; let b = self.data.get(self.pos..end).ok_or(Error::Truncated(self.pos))?; self.pos=end; Value::Bytes(b) },
            2 => { let len = usize::try_from(self.varint()?).map_err(|_| Error::Limit("length"))?; let end=self.pos.checked_add(len).ok_or(Error::Limit("length"))?; let b=self.data.get(self.pos..end).ok_or(Error::Truncated(self.pos))?; self.pos=end; Value::Bytes(b) },
            5 => { let end=self.pos.checked_add(4).ok_or(Error::Truncated(self.pos))?; let b=self.data.get(self.pos..end).ok_or(Error::Truncated(self.pos))?; self.pos=end; Value::Bytes(b) },
            _ => return Err(Error::Invalid { offset, reason: "unsupported wire type" }),
        };
        Ok(Some(Field { number, wire, value, offset }))
    }
}

fn fields(data: &[u8]) -> Result<Vec<Field<'_>>, Error> { let mut d=Decoder { data, pos:0 }; let mut v=Vec::new(); while let Some(f)=d.next()? { v.push(f); } Ok(v) }
fn bytes(f: Field<'_>) -> Result<&[u8], Error> { match (f.wire, f.value) { (2, Value::Bytes(v)) => Ok(v), _ => Err(Error::Invalid { offset:f.offset, reason:"expected length-delimited field" }) } }
fn string(f: Field<'_>) -> Result<String, Error> { std::str::from_utf8(bytes(f)?).map(str::to_owned).map_err(|_| Error::Invalid { offset:f.offset, reason:"invalid UTF-8 string" }) }
fn varint(f: Field<'_>) -> Result<u64, Error> { match (f.wire, f.value) { (0, Value::Varint(v)) => Ok(v), _ => Err(Error::Invalid { offset:f.offset, reason:"expected varint field" }) } }

#[derive(Default)]
struct RawMethod { name: Option<String>, input: Option<String>, output: Option<String>, client: bool, server: bool }
#[derive(Default)]
struct RawService { name: Option<String>, methods: Vec<RawMethod> }
#[derive(Default)]
struct RawFile { package: String, services: Vec<RawService>, messages: Vec<(String, usize)> }

fn message(data: &[u8], scope: &str, depth: usize, limits: Limits, count: &mut usize, out: &mut Vec<(String, usize)>) -> Result<(), Error> {
    if depth > limits.max_depth { return Err(Error::Limit("nesting depth")); }
    *count += 1; if *count > limits.max_messages { return Err(Error::Limit("messages")); }
    let fs=fields(data)?; let name=fs.iter().find(|f| f.number==1).map(|f|string(*f)).transpose()?.ok_or(Error::Invalid { offset:0, reason:"message is missing name" })?;
    let fq=if scope.is_empty(){name.clone()}else{format!("{scope}.{name}")}; out.push((fq.clone(), depth));
    for f in fs.iter().filter(|f| f.number==3) { message(bytes(*f)?, &fq, depth+1, limits, count, out)?; }
    Ok(())
}

fn parse_file(data: &[u8], limits: Limits, messages: &mut usize, services: &mut usize, methods: &mut usize) -> Result<RawFile, Error> {
    let fs=fields(data)?; let mut file=RawFile::default();
    if let Some(f)=fs.iter().find(|f|f.number==2) { file.package=string(*f)?; }
    for f in fs.iter().filter(|f|f.number==4) { message(bytes(*f)?, &file.package, 1, limits, messages, &mut file.messages)?; }
    for f in fs.iter().filter(|f|f.number==6) {
        *services+=1; if *services>limits.max_services { return Err(Error::Limit("services")); }
        let sf=fields(bytes(*f)?)?; let name=sf.iter().find(|x|x.number==1).map(|x|string(*x)).transpose()?.ok_or(Error::Invalid{offset:f.offset,reason:"service is missing name"})?;
        let mut service=RawService{name:Some(name),methods:Vec::new()};
        for mf in sf.iter().filter(|x|x.number==2) {
            *methods+=1; if *methods>limits.max_methods { return Err(Error::Limit("methods")); }
            let mfs=fields(bytes(*mf)?)?; let mut m=RawMethod::default();
            for x in &mfs { match x.number { 1=>m.name=Some(string(*x)?), 2=>m.input=Some(string(*x)?), 3=>m.output=Some(string(*x)?), 5=>m.client=varint(*x)?!=0, 6=>m.server=varint(*x)?!=0, _=>() } }
            if m.name.is_none() || m.input.is_none() || m.output.is_none() { return Err(Error::Invalid{offset:mf.offset,reason:"method is missing name or message type"}); }
            service.methods.push(m);
        }
        file.services.push(service);
    }
    Ok(file)
}

pub fn compile(data: &[u8], limits: Limits) -> Result<Manifest, Error> {
    if data.len()>limits.max_bytes { return Err(Error::Limit("bytes")); }
    let root=fields(data)?; let file_fields:Vec<_>=root.iter().filter(|f|f.number==1).collect();
    if file_fields.len()>limits.max_files { return Err(Error::Limit("files")); }
    let mut message_count=0; let mut service_count=0; let mut method_count=0; let mut files=Vec::new();
    for f in file_fields { files.push(parse_file(bytes(*f)?,limits,&mut message_count,&mut service_count,&mut method_count)?); }
    let mut known=BTreeSet::new(); let mut diagnostics=Vec::new();
    for file in &files { for (m,_) in &file.messages { if !known.insert(m.clone()) { diagnostics.push(Diagnostic{code:"duplicate_symbol".into(),subject:m.clone(),message:"message symbol is defined more than once".into()}); } } }
    let mut methods=Vec::new(); let mut paths=BTreeSet::new(); let mut service_symbols=BTreeSet::new();
    for file in files {
        for service in file.services {
            let service_name=service.name.unwrap(); let service_fq=if file.package.is_empty(){service_name}else{format!("{}.{}",file.package,service_name)};
            if !service_symbols.insert(service_fq.clone()) { diagnostics.push(Diagnostic{code:"duplicate_symbol".into(),subject:service_fq.clone(),message:"service symbol is defined more than once".into()}); }
            for raw in service.methods {
                let name=raw.name.unwrap(); let path=format!("/{service_fq}/{name}");
                if !paths.insert(path.clone()) { diagnostics.push(Diagnostic{code:"duplicate_path".into(),subject:path.clone(),message:"RPC path is defined more than once".into()}); }
                let input=raw.input.unwrap(); let output=raw.output.unwrap();
                for ty in [&input,&output] { let normalized=ty.trim_start_matches('.'); if !known.contains(normalized) { diagnostics.push(Diagnostic{code:"unresolved_type".into(),subject:path.clone(),message:format!("message type {ty} is not defined")}); } }
                methods.push(Method{path,input_type:input,output_type:output,client_streaming:raw.client,server_streaming:raw.server});
            }
        }
    }
    methods.sort_by(|a,b|a.path.cmp(&b.path).then(a.input_type.cmp(&b.input_type)).then(a.output_type.cmp(&b.output_type)));
    diagnostics.sort_by(|a,b|a.code.cmp(&b.code).then(a.subject.cmp(&b.subject)).then(a.message.cmp(&b.message)));
    Ok(Manifest{methods,diagnostics})
}
