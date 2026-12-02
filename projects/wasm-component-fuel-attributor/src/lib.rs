use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_functions: usize,
    pub max_instructions: usize,
    pub max_section_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self { Self { max_bytes: 16 * 1024 * 1024, max_functions: 100_000, max_instructions: 1_000_000, max_section_bytes: 16 * 1024 * 1024 } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CostModel {
    pub control: u64,
    pub call: u64,
    pub local_global: u64,
    pub load_store: u64,
    pub constant: u64,
    pub numeric: u64,
    pub conversion: u64,
    pub host_calls: BTreeMap<String, u64>,
    pub default_host_call: u64,
}
impl Default for CostModel {
    fn default() -> Self { Self { control: 1, call: 3, local_global: 1, load_store: 2, constant: 1, numeric: 1, conversion: 1, host_calls: BTreeMap::new(), default_host_call: 100 } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic { pub code: String, pub message: String }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionEstimate { pub index: u32, pub name: String, pub imported: bool, pub local_fuel: u64, pub reachable_exports: Vec<String>, pub calls: Vec<u32>, pub diagnostics: Vec<Diagnostic> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportEstimate { pub name: String, pub function: u32, pub fuel: Option<u64>, pub dominant_path: Vec<String>, pub diagnostics: Vec<Diagnostic> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report { pub schema_version: u32, pub functions: Vec<FunctionEstimate>, pub exports: Vec<ExportEstimate>, pub diagnostics: Vec<Diagnostic> }

#[derive(Debug, Clone)]
struct Function { name: String, imported: bool, local: u64, calls: Vec<u32>, indirect: bool, diagnostics: Vec<Diagnostic> }
struct Reader<'a> { bytes: &'a [u8], pos: usize }
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> { let b = *self.bytes.get(self.pos).ok_or("truncated binary")?; self.pos += 1; Ok(b) }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> { let end = self.pos.checked_add(n).ok_or("length overflow")?; let b = self.bytes.get(self.pos..end).ok_or("section exceeds input")?; self.pos = end; Ok(b) }
    fn u32(&mut self) -> Result<u32, String> { let mut n=0u32; for i in 0..5 { let b=self.byte()?; if i==4 && b&0xf0 !=0 { return Err("u32 LEB overflow".into()); } n |= u32::from(b&0x7f) << (i*7); if b&0x80==0 { return Ok(n); } } Err("invalid u32 LEB".into()) }
    fn name(&mut self) -> Result<String, String> { let n=self.u32()? as usize; String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "invalid UTF-8 name".into()) }
    fn done(&self) -> bool { self.pos == self.bytes.len() }
}
fn diag(code: &str, message: impl Into<String>) -> Diagnostic { Diagnostic { code: code.into(), message: message.into() } }
fn skip_signed(r: &mut Reader<'_>, max: usize) -> Result<(), String> { for _ in 0..max { if r.byte()? & 0x80 == 0 { return Ok(()); } } Err("invalid signed LEB".into()) }
fn skip_memarg(r: &mut Reader<'_>) -> Result<(), String> { r.u32()?; r.u32()?; Ok(()) }

fn decode_body(body: &[u8], model: &CostModel, instruction_budget: &mut usize) -> Result<(u64, Vec<u32>, bool, Vec<Diagnostic>), String> {
    let mut r=Reader{bytes:body,pos:0}; let groups=r.u32()?; if groups as usize > body.len() { return Err("impossible local group count".into()); }
    for _ in 0..groups { r.u32()?; match r.byte()? { 0x7f|0x7e|0x7d|0x7c|0x7b|0x70|0x6f => {}, x => return Err(format!("unsupported local type 0x{x:02x}")) } }
    let mut cost=0u64; let mut calls=Vec::new(); let mut indirect=false; let mut ds=Vec::new(); let mut depth=1usize;
    while !r.done() {
        *instruction_budget=instruction_budget.saturating_sub(1); if *instruction_budget==0 { return Err("instruction analysis limit exceeded".into()); }
        let op=r.byte()?;
        let c=match op {
            0x00|0x01|0x0f|0x1a|0x1b => model.control,
            0x02..=0x04 => { if r.byte()? != 0x40 { return Err("block types with values are unsupported".into()); } depth+=1; model.control },
            0x05 => model.control,
            0x0b => { depth-=1; model.control },
            0x0c|0x0d => { r.u32()?; model.control },
            0x0e => { let n=r.u32()?; for _ in 0..=n { r.u32()?; } model.control },
            0x10 => { calls.push(r.u32()?); model.call },
            0x11 => { r.u32()?; r.u32()?; indirect=true; ds.push(diag("indirect_call", "call_indirect target is unknown; estimate excludes possible callee costs")); model.call },
            0x20..=0x24 => { r.u32()?; model.local_global },
            0x28..=0x3e => { skip_memarg(&mut r)?; model.load_store },
            0x3f|0x40 => { r.byte()?; model.load_store },
            0x41 => { skip_signed(&mut r,5)?; model.constant },
            0x42 => { skip_signed(&mut r,10)?; model.constant },
            0x43 => { r.take(4)?; model.constant }, 0x44 => { r.take(8)?; model.constant },
            0x45..=0xa6 => model.numeric,
            0xa7..=0xbf => model.conversion,
            0xc0..=0xc4 => model.conversion,
            0xfc => { let sub=r.u32()?; match sub { 0..=7 => model.conversion, 8 => { r.u32()?; r.byte()?; model.load_store }, 9 => { r.u32()?; model.load_store }, 10 => { r.byte()?; r.byte()?; model.load_store }, 11 => { r.byte()?; model.load_store }, 12 => { r.u32()?; r.u32()?; model.load_store }, 13 => { r.u32()?; model.load_store }, 14 => { r.u32()?; r.u32()?; model.load_store }, 15..=17 => { r.u32()?; model.load_store }, _ => return Err(format!("unsupported 0xfc operator {sub}")) } },
            _ => return Err(format!("unsupported operator 0x{op:02x}")),
        };
        cost=cost.checked_add(c).ok_or("fuel estimate overflow")?;
        if depth==0 { if !r.done() { return Err("trailing bytes after function end".into()); } break; }
    }
    if depth != 0 { return Err("function body missing end opcode".into()); }
    Ok((cost,calls,indirect,ds))
}

/// Analyze a core WebAssembly module. Component binaries and unsupported proposals are reported explicitly.
pub fn analyze(bytes: &[u8], model: &CostModel, limits: &Limits) -> Result<Report,String> {
    if bytes.len()>limits.max_bytes { return Err("module byte limit exceeded".into()); }
    if bytes.get(..8)!=Some(b"\0asm\x01\0\0\0") { return Err("unsupported input: expected WebAssembly core module version 1 (component binaries are not yet decoded)".into()); }
    let mut r=Reader{bytes,pos:8}; let mut funcs=Vec::<Function>::new(); let mut defined_types=Vec::new(); let mut bodies=Vec::new(); let mut exports=Vec::<(String,u32)>::new(); let mut names=BTreeMap::<u32,String>::new(); let mut imported=0u32; let mut rank=0u8;
    while !r.done() {
        let id=r.byte()?; let len=r.u32()? as usize; if len>limits.max_section_bytes { return Err("section byte limit exceeded".into()); } let mut s=Reader{bytes:r.take(len)?,pos:0};
        if id>12 { return Err(format!("unsupported section id {id}")); }
        if id!=0 { let sr=match id {1..=9=>id,12=>10,10=>11,11=>12,_=>0}; if sr<=rank { return Err(format!("duplicate or out-of-order section {id}")); } rank=sr; }
        match id {
            1 => { let n=s.u32()?; for _ in 0..n { if s.byte()?!=0x60 { return Err("unsupported recursive or non-function type".into()); } let p=s.u32()?; for _ in 0..p { s.byte()?; } let q=s.u32()?; for _ in 0..q { s.byte()?; } } },
            2 => { let n=s.u32()?; for _ in 0..n { let module=s.name()?; let field=s.name()?; let kind=s.byte()?; if kind==0 { s.u32()?; let idx=imported; imported+=1; funcs.push(Function{name:format!("{module}.{field}"),imported:true,local:model.host_calls.get(&format!("{module}.{field}")).copied().unwrap_or(model.default_host_call),calls:vec![],indirect:false,diagnostics:vec![]}); let _=idx; } else { return Err(format!("unsupported non-function import kind {kind} for {module}.{field}")); } } },
            3 => { let n=s.u32()? as usize; if n+funcs.len()>limits.max_functions { return Err("function limit exceeded".into()); } for _ in 0..n { defined_types.push(s.u32()?); } },
            7 => { let n=s.u32()?; for _ in 0..n { let name=s.name()?; let kind=s.byte()?; let index=s.u32()?; if kind==0 { exports.push((name,index)); } else { return Err(format!("unsupported non-function export kind {kind}")); } } },
            10 => { let n=s.u32()?; for _ in 0..n { let size=s.u32()? as usize; bodies.push(s.take(size)?.to_vec()); } },
            0 => { let name=s.name()?; if name=="name" { while !s.done() { let subsection=s.byte()?; let size=s.u32()? as usize; let mut sub=Reader{bytes:s.take(size)?,pos:0}; if subsection==1 { let n=sub.u32()?; for _ in 0..n { names.insert(sub.u32()?,sub.name()?); } } } } else { s.pos=s.bytes.len(); } },
            _ => s.pos=s.bytes.len(),
        }
        if !s.done() { return Err(format!("malformed section {id}")); }
    }
    if bodies.len()!=defined_types.len() { return Err("function and code section counts differ".into()); }
    if bodies.len()+funcs.len()>limits.max_functions { return Err("function limit exceeded".into()); }
    let mut budget=limits.max_instructions;
    for (i,body) in bodies.iter().enumerate() { let idx=imported as usize+i; let (local,calls,indirect,diagnostics)=decode_body(body,model,&mut budget).map_err(|e|format!("malformed/unsupported function {idx}: {e}"))?; funcs.push(Function{name:names.get(&(idx as u32)).cloned().unwrap_or_else(||format!("func[{idx}]")),imported:false,local,calls,indirect,diagnostics}); }
    let mut global=Vec::new(); for f in &funcs { for &to in &f.calls { if to as usize>=funcs.len() { return Err(format!("function call index {to} out of range")); } } }
    let mut exps=Vec::new();
    for (name,root) in exports { if root as usize>=funcs.len() { return Err(format!("export {name} function index {root} out of range")); }
        let mut active=Vec::new(); let (fuel,path,mut ds)=walk(root as usize,&funcs,&mut active);
        let reachable=reachable(root as usize,&funcs); for idx in &reachable { global.push((*idx,name.clone())); }
        ds.sort_by(|a,b|a.code.cmp(&b.code).then(a.message.cmp(&b.message))); ds.dedup_by(|a,b|a.code==b.code&&a.message==b.message);
        exps.push(ExportEstimate{name,function:root,fuel,dominant_path:path.into_iter().map(|x|funcs[x].name.clone()).collect(),diagnostics:ds});
    }
    let mut fs=Vec::new(); for (idx,f) in funcs.iter().enumerate() { let mut rs:Vec<_>=global.iter().filter(|(i,_)|*i==idx).map(|(_,n)|n.clone()).collect(); rs.sort();rs.dedup(); fs.push(FunctionEstimate{index:idx as u32,name:f.name.clone(),imported:f.imported,local_fuel:f.local,reachable_exports:rs,calls:f.calls.clone(),diagnostics:f.diagnostics.clone()}); }
    exps.sort_by(|a,b|a.name.cmp(&b.name));
    Ok(Report{schema_version:1,functions:fs,exports:exps,diagnostics:Vec::new()})
}
fn reachable(root:usize,fs:&[Function])->BTreeSet<usize>{ let mut seen=BTreeSet::new(); let mut todo=vec![root]; while let Some(i)=todo.pop(){if seen.insert(i){todo.extend(fs[i].calls.iter().map(|x|*x as usize));}} seen }
fn walk(i:usize,fs:&[Function],active:&mut Vec<usize>)->(Option<u64>,Vec<usize>,Vec<Diagnostic>){
    if active.contains(&i) { return (None,active.clone(),vec![diag("recursion",format!("recursive call reaches function {i}; execution count is unbounded"))]); }
    active.push(i); let f=&fs[i]; let mut total=f.local; let mut path=vec![i]; let mut ds=f.diagnostics.clone(); let mut unbounded=f.indirect;
    for child in &f.calls { let (cost,child_path,child_ds)=walk(*child as usize,fs,active); ds.extend(child_ds); match cost { Some(c)=>total=total.saturating_add(c),None=>unbounded=true } if child_path.len()>path.len(){path=child_path;} }
    active.pop(); (if unbounded {None}else{Some(total)},path,ds)
}
