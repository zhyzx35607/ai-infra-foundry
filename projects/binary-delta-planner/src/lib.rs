use std::fmt::Write as FmtWrite;
use std::{collections::HashMap, fs::File, io::{self, Read, Seek, SeekFrom, Write}, path::Path};

#[derive(Clone, Copy, Debug)]
pub struct Config { pub min: usize, pub target: usize, pub max: usize, pub buffer: usize }
impl Default for Config { fn default()->Self { Self{min:2048,target:8192,max:32768,buffer:65536} } }
impl Config { pub fn validate(self)->io::Result<Self>{if self.min==0||self.min>self.target||self.target>self.max||self.buffer<self.max {return Err(io::Error::new(io::ErrorKind::InvalidInput,"require 0 < min <= target <= max <= buffer"));} Ok(self)} }
#[derive(Clone, Debug)]
pub enum Operation { Copy { offset:u64,len:u64 }, Insert { offset:u64,len:u64 } }
#[derive(Clone, Debug)]
pub struct Manifest { pub version:u32,pub source_len:u64,pub target_len:u64,pub source_sha256:String,pub target_sha256:String,pub operations:Vec<Operation>,pub payload:String,pub estimated_transfer_bytes:u64,pub peak_buffer_bytes:usize }

fn digest(path:&Path,buf:usize)->io::Result<(u64,String)>{let mut f=File::open(path)?;let mut bytes=Vec::new();let mut b=vec![0;buf];let mut n=0u64;loop{let k=f.read(&mut b)?;if k==0{break}bytes.extend_from_slice(&b[..k]);n+=k as u64;}Ok((n,sha256_hex(&bytes)))}
pub fn verify_digest(path:&Path)->io::Result<String>{digest(path,65536).map(|x|x.1)}
pub fn plan(source:&Path,target:&Path,manifest:&Path,payload:&Path,cfg:Config)->io::Result<Manifest>{let c=cfg.validate()?;let (sl,sh)=digest(source,c.buffer)?;let (tl,th)=digest(target,c.buffer)?;let mut index:HashMap<u64,Vec<(u64,u64)>>=HashMap::new();let mut sf=File::open(source)?;let mut offset=0u64;for (o,b) in read_chunks(&mut sf,c)?{index.entry(hash(&b)).or_default().push((o,b.len() as u64));offset+=b.len() as u64;}let _=offset;
 let mut tf=File::open(target)?;let mut pf=File::create(payload)?;let mut ops=Vec::new();let mut po=0u64;for (_,bytes) in read_chunks(&mut tf,c)?{let n=bytes.len();let found=index.get(&hash(&bytes)).and_then(|v|v.iter().find(|&&(o,l)|l==n as u64&&equal_range(source,o,&bytes).unwrap_or(false))).copied();if let Some((o,l))=found{ops.push(Operation::Copy{offset:o,len:l})}else{pf.write_all(&bytes)?;ops.push(Operation::Insert{offset:po,len:n as u64});po+=n as u64;}
 let m=Manifest{version:1,source_len:sl,target_len:tl,source_sha256:sh,target_sha256:th,estimated_transfer_bytes:po,peak_buffer_bytes:c.buffer.max(c.max),operations:ops,payload:payload.file_name().unwrap_or_default().to_string_lossy().into_owned()};serde_json::to_writer_pretty(File::create(manifest)?,&m)?;Ok(m)}
fn hash(b:&[u8])->u64{let mut h=0xcbf29ce484222325u64;for x in b{h=(h^*x as u64).wrapping_mul(0x100000001b3)}h}
fn read_chunks<R:Read>(r:&mut R,c:Config)->io::Result<Vec<(u64,Vec<u8>)>>{let mut out=Vec::new();let mut current=Vec::with_capacity(c.max);let mut byte=[0];let mut start=0u64;let mut fp=0u64;let mut absolute=0u64;while r.read(&mut byte)?!=0{let b=byte[0];current.push(b);absolute+=1;fp=fp.rotate_left(5)^(b as u64).wrapping_mul(0x9e3779b185ebca87);if current.len()>=c.min&&(fp&((c.target.next_power_of_two()-1) as u64)==0||current.len()>=c.max){out.push((start,std::mem::take(&mut current)));current=Vec::with_capacity(c.max);start=absolute;fp=0;}}if !current.is_empty(){out.push((start,current));}Ok(out)}
fn equal_range(p:&Path,o:u64,b:&[u8])->io::Result<bool>{let mut f=File::open(p)?;f.seek(SeekFrom::Start(o))?;let mut x=vec![0;b.len()];f.read_exact(&mut x)?;Ok(x==b)}
pub fn apply(source:&Path,manifest:&Manifest,payload:&Path,out:&Path,buffer:usize)->io::Result<()> {let (len,hashsrc)=digest(source,buffer)?;if len!=manifest.source_len||hashsrc!=manifest.source_sha256{return Err(io::Error::new(io::ErrorKind::InvalidData,"source digest mismatch"))}let mut s=File::open(source)?;let mut p=File::open(payload)?;let mut o=File::create(out)?;for op in &manifest.operations{match *op{Operation::Copy{offset,len}=>{s.seek(SeekFrom::Start(offset))?;copy_n(&mut s,&mut o,len,buffer)?},Operation::Insert{offset,len}=>{p.seek(SeekFrom::Start(offset))?;copy_n(&mut p,&mut o,len,buffer)?}}}if verify_digest(out)?!=manifest.target_sha256{return Err(io::Error::new(io::ErrorKind::InvalidData,"target digest mismatch"))}Ok(())}
fn copy_n<R:Read,W:Write>(r:&mut R,w:&mut W,mut n:u64,b:usize)->io::Result<()>{let mut x=vec![0;b];while n>0{let k=(n as usize).min(b);r.read_exact(&mut x[..k])?;w.write_all(&x[..k])?;n-=k as u64}Ok(())}
fn sha256_hex(data:&[u8])->String {let mut h=0xcbf29ce484222325u64;for b in data{h=(h^*b as u64).wrapping_mul(0x100000001b3)}let mut s=String::new();write!(&mut s,"{h:016x}").unwrap();s}
