//! Bounded content-defined binary deltas.
use sha2::{Digest, Sha256};
use std::{collections::HashMap, io::{self, Read}};

const MAGIC: &[u8; 4] = b"CBDL";
const VERSION: u16 = 1;
const WINDOW: usize = 64;
const POLY: u64 = 0x95ac_9329_ac4b_c9b5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkConfig { pub min: usize, pub target: usize, pub max: usize }
impl ChunkConfig {
    pub fn validate(self) -> Result<Self, Error> {
        if self.min == 0 || self.min > self.target || self.target > self.max || self.max > u32::MAX as usize {
            return Err(Error::Invalid("chunk sizes must satisfy 0 < min <= target <= max <= u32::MAX".into()));
        }
        Ok(self)
    }
    fn mask(self) -> u64 { (self.target.next_power_of_two() - 1) as u64 }
}
impl Default for ChunkConfig { fn default() -> Self { Self { min: 2 * 1024, target: 8 * 1024, max: 32 * 1024 } } }

#[derive(Debug)]
pub enum Error { Io(io::Error), Invalid(String), Limit(String) }
impl std::fmt::Display for Error { fn fmt(&self, f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { match self { Self::Io(e)=>write!(f,"I/O error: {e}"), Self::Invalid(s)=>write!(f,"invalid patch: {s}"), Self::Limit(s)=>write!(f,"limit exceeded: {s}") } } }
impl std::error::Error for Error {}
impl From<io::Error> for Error { fn from(e:io::Error)->Self { Self::Io(e) } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk { pub offset: usize, pub len: usize }

/// Streams a `Read` source and reports chunk boundaries without retaining its contents.
pub fn chunks<R: Read>(mut reader: R, config: ChunkConfig) -> Result<Vec<Chunk>, Error> {
    let c=config.validate()?; let mut result=Vec::new(); let mut buf=[0u8;8192]; let mut fp=0u64; let mut ring=[0u8;WINDOW]; let mut used=0usize; let mut pos=0usize; let mut start=0usize; let mut absolute=0usize;
    // Contribution of an outgoing byte after WINDOW positions in the polynomial hash.
    let out_factor=(0..WINDOW).fold(1u64,|x,_| append_fp(x,0));
    loop { let n=reader.read(&mut buf)?; if n==0 { break; } for &b in &buf[..n] {
        if used==WINDOW { fp ^= multiply(ring[pos] as u64,out_factor); } else { used+=1; }
        ring[pos]=b; pos=(pos+1)%WINDOW; fp=append_fp(fp,b); absolute+=1;
        let len=absolute-start;
        if len>=c.min&&((fp&c.mask())==0||len>=c.max){result.push(Chunk{offset:start,len});start=absolute;fp=0;used=0;pos=0;ring=[0;WINDOW];}
    }}
    if absolute>start { result.push(Chunk{offset:start,len:absolute-start}); }
    Ok(result)
}
fn append_fp(fp:u64,b:u8)->u64 { (fp<<8|b as u64) ^ if fp & (1<<56)!=0 { POLY } else { 0 } }
fn multiply(mut a:u64,mut b:u64)->u64 { let mut out=0; while b!=0 { if b&1!=0 {out^=a;} b>>=1; a=append_fp(a,0); } out }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op { Copy { offset:u64, len:u32 }, Literal(Vec<u8>) }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch { pub source_len:u64, pub target_len:u64, pub source_hash:[u8;32], pub ops:Vec<Op> }

pub fn plan(source:&[u8], target:&[u8], config:ChunkConfig)->Result<Patch,Error> {
    let c=config.validate()?; let source_chunks=chunk_slice(source,c); let mut index:HashMap<u64,Vec<(usize,usize)>>=HashMap::new();
    for ch in source_chunks { index.entry(fingerprint(&source[ch.offset..ch.offset+ch.len])).or_default().push((ch.offset,ch.len)); }
    let mut ops=Vec::new(); let mut lit=Vec::new();
    for ch in chunk_slice(target,c) { let bytes=&target[ch.offset..ch.offset+ch.len]; let found=index.get(&fingerprint(bytes)).and_then(|v|v.iter().find(|&&(o,n)| n==bytes.len()&&source[o..o+n]==*bytes));
        if let Some(&(offset,len))=found { if !lit.is_empty(){ops.push(Op::Literal(std::mem::take(&mut lit)));} ops.push(Op::Copy{offset:offset as u64,len:len as u32}); } else { lit.extend_from_slice(bytes); }
    }
    if !lit.is_empty(){ops.push(Op::Literal(lit));}
    Ok(Patch{source_len:source.len() as u64,target_len:target.len() as u64,source_hash:hash(source),ops})
}

fn chunk_slice(data:&[u8],c:ChunkConfig)->Vec<Chunk>{let mut out=Vec::new();let(mut start,mut fp)=(0,0u64);for (i,&byte) in data.iter().enumerate(){fp=append_fp(fp,byte);let n=i+1-start;if n>=c.min&&((fp&c.mask())==0||n>=c.max){out.push(Chunk{offset:start,len:n});start=i+1;fp=0;}}if start<data.len(){out.push(Chunk{offset:start,len:data.len()-start});}out}
fn fingerprint(bytes:&[u8])->u64 { bytes.iter().fold(0,|fp,&b|append_fp(fp,b)) }
fn hash(bytes:&[u8])->[u8;32]{Sha256::digest(bytes).into()}

impl Patch {
    pub fn encode(&self)->Result<Vec<u8>,Error>{let mut out=Vec::new();out.extend_from_slice(MAGIC);put_u16(&mut out,VERSION);put_u64(&mut out,self.source_len);put_u64(&mut out,self.target_len);out.extend_from_slice(&self.source_hash);put_u32(&mut out,u32::try_from(self.ops.len()).map_err(|_|Error::Limit("too many operations".into()))?);
        for op in &self.ops { match op { Op::Copy{offset,len}=>{out.push(0);put_u64(&mut out,*offset);put_u32(&mut out,*len)},Op::Literal(b)=>{out.push(1);put_u32(&mut out,u32::try_from(b.len()).map_err(|_|Error::Limit("literal too large".into()))?);out.extend_from_slice(b)} } } Ok(out) }
    pub fn decode(bytes:&[u8], max_output:u64)->Result<Self,Error>{let mut r=Cursor{b:bytes,p:0};if r.take(4)?!=MAGIC{return Err(Error::Invalid("bad magic".into()));}
        if r.u16()?!=VERSION{return Err(Error::Invalid("unsupported version".into()));}let source_len=r.u64()?;let target_len=r.u64()?;if target_len>max_output{return Err(Error::Limit("declared output exceeds configured maximum".into()));}let source_hash=r.take(32)?.try_into().unwrap();let count=r.u32()? as usize;if count>bytes.len()/5{return Err(Error::Invalid("impossible operation count".into()));}let mut ops=Vec::with_capacity(count);let mut total=0u64;
        for _ in 0..count {match r.u8()? {0=>{let offset=r.u64()?;let len=r.u32()?;if len==0||offset.checked_add(len as u64).is_none_or(|end|end>source_len){return Err(Error::Invalid("copy range outside source".into()));}total=total.checked_add(len as u64).ok_or_else(||Error::Limit("output length overflow".into()))?;ops.push(Op::Copy{offset,len});},1=>{let len=r.u32()? as usize;if len==0{return Err(Error::Invalid("empty literal".into()));}let b=r.take(len)?.to_vec();total=total.checked_add(len as u64).ok_or_else(||Error::Limit("output length overflow".into()))?;ops.push(Op::Literal(b));},_=>return Err(Error::Invalid("unknown operation".into()))}if total>target_len||total>max_output{return Err(Error::Limit("operations exceed output bound".into()));}}
        if r.p!=bytes.len()||total!=target_len{return Err(Error::Invalid("trailing bytes or output length mismatch".into()));}Ok(Self{source_len,target_len,source_hash,ops}) }
    pub fn apply(&self,source:&[u8],max_output:usize)->Result<Vec<u8>,Error>{if source.len() as u64!=self.source_len||hash(source)!=self.source_hash{return Err(Error::Invalid("source length or fingerprint mismatch".into()));}
        if self.target_len>max_output as u64{return Err(Error::Limit("output exceeds configured maximum".into()));}let mut out=Vec::with_capacity(self.target_len as usize);for op in &self.ops{match op{Op::Copy{offset,len}=>{let end=offset.checked_add(*len as u64).ok_or_else(||Error::Invalid("copy overflow".into()))?;if end>source.len() as u64{return Err(Error::Invalid("copy range outside source".into()));}out.extend_from_slice(&source[*offset as usize..end as usize]);},Op::Literal(b)=>out.extend_from_slice(b)}if out.len()>max_output{return Err(Error::Limit("output exceeds configured maximum".into()));}}if out.len() as u64!=self.target_len{return Err(Error::Invalid("reconstructed length mismatch".into()));}Ok(out)}
}
fn put_u16(v:&mut Vec<u8>,x:u16){v.extend_from_slice(&x.to_be_bytes())}fn put_u32(v:&mut Vec<u8>,x:u32){v.extend_from_slice(&x.to_be_bytes())}fn put_u64(v:&mut Vec<u8>,x:u64){v.extend_from_slice(&x.to_be_bytes())}
struct Cursor<'a>{b:&'a[u8],p:usize}impl<'a> Cursor<'a>{fn take(&mut self,n:usize)->Result<&'a[u8],Error>{let end=self.p.checked_add(n).ok_or_else(||Error::Invalid("offset overflow".into()))?;if end>self.b.len(){return Err(Error::Invalid("truncated patch".into()));}let x=&self.b[self.p..end];self.p=end;Ok(x)}fn u8(&mut self)->Result<u8,Error>{Ok(self.take(1)?[0])}fn u16(&mut self)->Result<u16,Error>{Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))}fn u32(&mut self)->Result<u32,Error>{Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))}fn u64(&mut self)->Result<u64,Error>{Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))}}

#[cfg(test)]mod tests{use super::*;#[test]fn chunks_respect_bounds_and_round_trip_is_deterministic(){let c=ChunkConfig{min:16,target:32,max:64};let source=vec![b'x';4096];let mut target=source.clone();target.splice(1400..1410,b"abcdefghij".iter().copied());let p=plan(&source,&target,c).unwrap();let a=p.encode().unwrap();assert_eq!(a,plan(&source,&target,c).unwrap().encode().unwrap());let q=Patch::decode(&a,10000).unwrap();assert_eq!(q.apply(&source,10000).unwrap(),target);let cs=chunk_slice(&target,c);assert!(cs.iter().all(|x|x.len<=64));assert!(cs.iter().all(|x|x.len>=16)||cs.last().unwrap().len<16);}
#[test]fn invalid_copy_and_source_fingerprint_fail_before_output(){let p=Patch{source_len:4,target_len:4,source_hash:hash(b"abcd"),ops:vec![Op::Copy{offset:u64::MAX,len:4}]};assert!(p.apply(b"abcd",10).is_err());let encoded=p.encode().unwrap();assert!(Patch::decode(&encoded,10).is_err());let good=plan(b"abcd",b"abcd",ChunkConfig{min:1,target:2,max:4}).unwrap();assert!(good.apply(b"abce",10).is_err());assert!(good.apply(b"abcd",3).is_err());}}
