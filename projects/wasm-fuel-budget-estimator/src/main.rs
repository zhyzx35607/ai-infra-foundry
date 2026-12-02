use std::{env, fs, process};

#[derive(Debug)]
struct Reader<'a> { b: &'a [u8], p: usize }
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> { let x=*self.b.get(self.p).ok_or("truncated input")?; self.p+=1; Ok(x) }
    fn bytes(&mut self,n:usize)->Result<&'a [u8],String>{let end=self.p.checked_add(n).ok_or("length overflow")?;let x=self.b.get(self.p..end).ok_or("section exceeds input")?;self.p=end;Ok(x)}
    fn u32(&mut self)->Result<u32,String>{let mut v=0u32;for i in 0..5 {let x=self.byte()?; if i==4 && x&0xf0!=0{return Err("u32 leb overflow".into())} v|=((x&127) as u32)<<(i*7);if x&128==0{return Ok(v)}}Err("unterminated u32 leb".into())}
    fn name(&mut self)->Result<String,String>{let n=self.u32()? as usize;let s=self.bytes(n)?;String::from_utf8(s.to_vec()).map_err(|_|"invalid utf-8 name".into())}
}
#[derive(Default)] struct Counts { funcs:Vec<Vec<u8>>, imports:u32, imported_memory:bool, memories:Vec<(u32,Option<u32>)> }
fn limits(r:&mut Reader<'_>)->Result<(u32,Option<u32>),String>{let flags=r.u32()?; if flags>1{return Err("unsupported memory limits flags".into())}let min=r.u32()?;let max=if flags==1{Some(r.u32()?)}else{None};Ok((min,max))}
fn analyze(data:&[u8])->Result<String,String>{
 if data.len()>16*1024*1024{return Err("module exceeds 16 MiB limit".into())}
 let mut r=Reader{b:data,p:0};if r.bytes(8)?!=b"\0asm\x01\0\0\0"{return Err("bad wasm magic or version".into())}
 let mut c=Counts::default();let(mut types,mut defined,mut bodies)=(0u32,0u32,Vec::new());let mut last=0;
 while r.p<r.b.len(){let id=r.byte()?;let n=r.u32()? as usize;let payload=r.bytes(n)?;if id>12{return Err("unknown section id".into())}if id!=0{if id<=last{return Err("duplicate or out-of-order section".into())}last=id} let mut s=Reader{b:payload,p:0};
 match id {1=>{types=s.u32()?; if types>100000{return Err("type count limit exceeded".into())}},2=>{let k=s.u32()?;if k>100000{return Err("import count limit exceeded".into())}for _ in 0..k {s.name()?;s.name()?;match s.byte()?{0=>{s.u32()?;c.imports+=1},1=>{s.byte()?;s.u32()?;s.u32()?;c.imports+=1},2=>{let lim=limits(&mut s)?;c.memories.push(lim);c.imported_memory=true;c.imports+=1},3=>{s.byte()?;s.byte()?;c.imports+=1},_=>return Err("invalid import kind".into())}}},3=>{defined=s.u32()?;if defined>100000{return Err("function count limit exceeded".into())}for _ in 0..defined{if s.u32()?>=types{return Err("function type index out of range".into())}}},5=>{let k=s.u32()?;if k>10000{return Err("memory count limit exceeded".into())}for _ in 0..k{c.memories.push(limits(&mut s)?)}},10=>{let k=s.u32()?;for _ in 0..k{let z=s.u32()? as usize;bodies.push(s.bytes(z)?.to_vec())}},_=>()}
 if s.p!=s.b.len(){return Err(format!("section {id} has trailing or malformed bytes"))}
 }
 if bodies.len()!=defined as usize{return Err("function/code count mismatch".into())}
 let mut estimates=Vec::new();for (i,body) in bodies.iter().enumerate(){let mut b=Reader{b:body,p:0};let locals=b.u32()?;if locals>100000{return Err("local group limit exceeded".into())}for _ in 0..locals{b.u32()?;b.byte()?;}let code=b.bytes(body.len()-b.p)?;let (count,grow)=scan(code)?;estimates.push((i,count,grow));}
 let total:u64=estimates.iter().map(|x|x.1).sum();let min_pages=c.memories.iter().map(|x|x.0).sum::<u32>();let max_pages=c.memories.iter().map(|x|x.1.unwrap_or(65536)).sum::<u32>();let growth=estimates.iter().any(|x|x.2);let peak=if growth {"unknown".to_string()}else{(min_pages as u64*65536).to_string()};
 let fs=estimates.iter().map(|(i,n,g)|format!("{{\"index\":{i},\"fuel_upper_bound\":{n},\"memory_grow\":{g}}}")).collect::<Vec<_>>().join(",");
 Ok(format!("{{\"functions\":[{fs}],\"module_fuel_upper_bound\":{total},\"memory_peak_bytes\":{peak},\"memory_declared_max_bytes\":{},\"imported_functions\":{},\"assumptions\":[\"one fuel unit per recognized opcode\",\"branches and loops require explicit loop bounds for finite execution bounds\",\"imported memory can change outside the module\"],\"diagnostics\":[{}]}}", max_pages as u64*65536,c.imports,if growth||c.imported_memory{"\"dynamic memory growth or imported memory prevents a finite static peak bound\""}else{""}))
}
fn scan(code:&[u8])->Result<(u64,bool),String>{
 let mut r=Reader{b:code,p:0}; let(mut count,mut depth,mut grow)=(0u64,0i32,false);
 while r.p<r.b.len(){ let op=r.byte()?; count+=1; match op {
  0x02|0x03|0x04=>{depth+=1;let t=r.byte()?;if t!=0x40 && t&0x80!=0 {let mut x=t;while x&0x80!=0{x=r.byte()?;}}},
  0x05=>{}, 0x0b=>{depth-=1;if depth<0{break}},
  0x0c|0x0d|0x10|0x20..=0x24=>{r.u32()?;},
  0x0e=>{r.u32()?;let n=r.u32()?;for _ in 0..n{r.u32()?;}},
  0x11=>{r.u32()?;r.u32()?;},
  0x28..=0x3e=>{r.u32()?;r.u32()?;},
  0x3f=>{r.byte()?;}, 0x40=>{r.byte()?;grow=true},
  0x41|0x42=>{while r.byte()?&0x80!=0{}}, 0x43=>{r.bytes(4)?;},0x44=>{r.bytes(8)?;},
  0x45..=0xc4|0x0f|0x1a|0x1b=>{}, _=>return Err(format!("unsupported opcode 0x{op:02x}"))
 }} Ok((count,grow))
}
fn main(){let mut args=env::args().skip(1);let path=args.next().unwrap_or_default();if path.is_empty(){eprintln!("usage: wasm-fuel-budget-estimator <module.wasm>");process::exit(2)}let data=fs::read(path).unwrap_or_else(|e|{eprintln!("read error: {e}");process::exit(2)});match analyze(&data){Ok(json)=>println!("{json}"),Err(e)=>{eprintln!("invalid or unsupported module: {e}");process::exit(1)}}}
