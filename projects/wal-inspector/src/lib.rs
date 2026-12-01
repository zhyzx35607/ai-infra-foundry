use serde::Serialize;
use std::io::{self, Read};

const MAGIC: [u8; 4] = *b"WAL1";
const HEADER: usize = 28;

#[derive(Clone, Copy, Debug)]
pub struct Config { pub max_record_size: usize }
impl Default for Config { fn default() -> Self { Self { max_record_size: 16 * 1024 * 1024 } } }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum Finding { CleanEof, IncompleteTail, ChecksumFailure, SequenceGap, InteriorCorruption }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub finding: Finding, pub safe_offset: u64, pub frames: u64, pub last_sequence: Option<u64>, pub detail: Option<String> }

#[derive(Debug)]
struct Frame { seq: u64, tx: u64, flags: u8, payload: Vec<u8> }
fn read_frame<R: Read>(r: &mut R, max: usize) -> io::Result<Option<Frame>> {
    let mut h=[0u8;HEADER]; let mut got=0;
    while got<HEADER { match r.read(&mut h[got..])? { 0 if got==0=>return Ok(None),0=>return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"partial header")),n=>got+=n } }
    if h[..4]!=MAGIC { return Err(io::Error::new(io::ErrorKind::InvalidData,"bad magic")); }
    let len=u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
    if len>max { return Err(io::Error::new(io::ErrorKind::InvalidData,"record exceeds configured limit")); }
    let seq=u64::from_le_bytes(h[8..16].try_into().unwrap()); let tx=u32::from_le_bytes(h[16..20].try_into().unwrap()) as u64;
    let flags=h[20]; let expected=u32::from_le_bytes(h[24..28].try_into().unwrap());
    let mut payload=vec![0;len]; r.read_exact(&mut payload)?;
    let actual=checksum(&h[..20], &payload);
    if expected!=actual { return Err(io::Error::new(io::ErrorKind::PermissionDenied,"checksum mismatch")); }
    Ok(Some(Frame{seq,tx,flags,payload}))
}
fn checksum(h:&[u8], p:&[u8])->u32 { h.iter().chain(p).fold(0x811c9dc5u32,|v,b|(v^u32::from(*b)).wrapping_mul(0x01000193)) }

pub fn analyze<R: Read>(mut reader:R, config:Config)->io::Result<Report>{
    let mut offset=0u64; let mut safe=0u64; let mut frames=0; let mut last=None; let mut open_tx=None;
    loop { let start=offset; let mut counted=0u64; let mut tee=CountRead{inner:&mut reader,count:&mut counted};
        let frame=read_frame(&mut tee,config.max_record_size); offset+=counted;
        match frame {
            Ok(None)=>return Ok(Report{finding:Finding::CleanEof,safe_offset:safe,frames,last_sequence:last,detail:None}),
            Err(e)=> { let finding=if e.kind()==io::ErrorKind::UnexpectedEof {Finding::IncompleteTail} else if e.kind()==io::ErrorKind::PermissionDenied {Finding::ChecksumFailure} else {Finding::InteriorCorruption}; return Ok(Report{finding,safe_offset:safe,frames,last_sequence:last,detail:Some(e.to_string())}); },
            Ok(Some(f))=>{
                if last.is_some_and(|n| f.seq!=n+1) { return Ok(Report{finding:Finding::SequenceGap,safe_offset:safe,frames,last_sequence:last,detail:Some(format!("sequence {} after {:?}",f.seq,last))}); }
                last=Some(f.seq); frames+=1;
                if open_tx.is_none() { open_tx=Some(f.tx); }
                if f.flags&2!=0 && open_tx==Some(f.tx) { safe=offset; open_tx=None; }
                let _=(&f.payload,start);
            }
        }
    }
}
struct CountRead<'a,R>{inner:&'a mut R,count:&'a mut u64}
impl<R:Read> Read for CountRead<'_,R>{fn read(&mut self,b:&mut[u8])->io::Result<usize>{let n=self.inner.read(b)?;*self.count+=n as u64;Ok(n)}}

pub fn encode(seq:u64,tx:u32,flags:u8,payload:&[u8])->Vec<u8>{let mut h=Vec::from(MAGIC);h.extend((payload.len() as u32).to_le_bytes());h.extend(seq.to_le_bytes());h.extend(tx.to_le_bytes());h.extend([flags,0,0,0]);let c=checksum(&h[..20],payload);h.extend(c.to_le_bytes());h.extend(payload);h}
