use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::{self, File, OpenOptions}, io::{self, Read, Write}, path::{Path, PathBuf}};
use thiserror::Error;

const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lifecycle { Open, Completed { sha256: String, size: u64 }, Aborted }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartRecord { pub number: u32, pub size: u64, pub sha256: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub upload_id: String,
    pub expected_parts: u32,
    pub max_part_size: u64,
    pub lifecycle: Lifecycle,
    pub parts: BTreeMap<u32, PartRecord>,
}

#[derive(Debug, Error)]
pub enum UploadError {
    #[error("invalid part number {0}")] InvalidPart(u32),
    #[error("part {0} exceeds configured size bound")] PartTooLarge(u32),
    #[error("part {0} conflicts with a previously accepted part")] ConflictingPart(u32),
    #[error("upload is not open")] NotOpen,
    #[error("upload is incomplete; missing parts: {0:?}")] Incomplete(Vec<u32>),
    #[error("checksum mismatch") ] ChecksumMismatch,
    #[error("manifest version {0} is unsupported")] UnsupportedVersion(u32),
    #[error("manifest is corrupt: {0}")] CorruptManifest(String),
    #[error(transparent)] Io(#[from] io::Error),
    #[error(transparent)] Json(#[from] serde_json::Error),
}

/// Storage adapters implement bounded writes and reads without coupling the state engine to a provider.
pub trait PartStore {
    fn put_part(&mut self, upload_id: &str, number: u32, data: &[u8]) -> io::Result<()>;
    fn read_part(&self, upload_id: &str, number: u32) -> io::Result<Box<dyn Read + '_>>;
}

#[derive(Debug, Clone)]
pub struct FilePartStore { root: PathBuf }
impl FilePartStore {
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> { let root=root.into(); fs::create_dir_all(&root)?; Ok(Self { root }) }
    fn part_path(&self, id: &str, n:u32)->PathBuf { self.root.join(format!("{id}.{n}.part")) }
}
impl PartStore for FilePartStore {
    fn put_part(&mut self,id:&str,n:u32,data:&[u8])->io::Result<()> { let mut f=File::create(self.part_path(id,n))?; f.write_all(data)?; f.sync_all() }
    fn read_part(&self,id:&str,n:u32)->io::Result<Box<dyn Read+'_>> { Ok(Box::new(File::open(self.part_path(id,n))?)) }
}

pub struct UploadEngine<S> { manifest: Manifest, manifest_path: PathBuf, store: S }
impl<S: PartStore> UploadEngine<S> {
    pub fn create(upload_id: impl Into<String>, expected_parts:u32, max_part_size:u64, manifest_path:impl Into<PathBuf>, store:S)->Result<Self,UploadError> {
        if expected_parts==0 { return Err(UploadError::InvalidPart(0)); }
        let engine=Self { manifest:Manifest { version:MANIFEST_VERSION, upload_id:upload_id.into(), expected_parts,max_part_size,lifecycle:Lifecycle::Open,parts:BTreeMap::new() }, manifest_path:manifest_path.into(),store };
        engine.persist()?; Ok(engine)
    }
    pub fn recover(manifest_path:impl Into<PathBuf>,store:S)->Result<Self,UploadError> {
        let path=manifest_path.into(); let bytes=fs::read(&path)?;
        let manifest:Manifest=serde_json::from_slice(&bytes).map_err(|e|UploadError::CorruptManifest(e.to_string()))?;
        if manifest.version!=MANIFEST_VERSION { return Err(UploadError::UnsupportedVersion(manifest.version)); }
        let engine=Self {manifest,manifest_path:path,store}; engine.validate_manifest()?; Ok(engine)
    }
    pub fn manifest(&self)->&Manifest { &self.manifest }
    pub fn into_store(self)->S { self.store }
    fn ensure_open(&self)->Result<(),UploadError> { if self.manifest.lifecycle==Lifecycle::Open { Ok(()) } else { Err(UploadError::NotOpen) } }
    fn part_valid(&self,n:u32)->bool { n>0 && n<=self.manifest.expected_parts }
    fn persist(&self)->Result<(),UploadError> {
        let path=&self.manifest_path; let parent=path.parent().unwrap_or(Path::new(".")); fs::create_dir_all(parent)?;
        let tmp=path.with_extension("manifest.tmp");
        let bytes=serde_json::to_vec(&self.manifest)?;
        let mut f=OpenOptions::new().create(true).truncate(true).write(true).open(&tmp)?; f.write_all(&bytes)?; f.sync_all()?;
        fs::rename(&tmp,path)?; if let Ok(dir)=File::open(parent) { let _=dir.sync_all(); } Ok(())
    }
    fn validate_manifest(&self)->Result<(),UploadError> {
        if self.manifest.expected_parts==0 || self.manifest.parts.iter().any(|(n,p)| !self.part_valid(*n)||p.number!=*n||p.size>self.manifest.max_part_size) { return Err(UploadError::CorruptManifest("invalid part metadata".into())); }
        Ok(())
    }
    pub fn put_part<R:Read>(&mut self,n:u32,reader:&mut R,expected_sha256:Option<&str>)->Result<PartRecord,UploadError> {
        self.ensure_open()?; if !self.part_valid(n) { return Err(UploadError::InvalidPart(n)); }
        let mut buf=Vec::new(); let mut block=[0u8;8192]; let mut hash=Sha256::new(); let mut size=0u64;
        loop { let count=reader.read(&mut block)?; if count==0 {break;} size+=count as u64; if size>self.manifest.max_part_size {return Err(UploadError::PartTooLarge(n));} hash.update(&block[..count]); buf.extend_from_slice(&block[..count]); }
        let digest=format!("{:x}",hash.finalize()); if expected_sha256.is_some_and(|v|v!=digest) { return Err(UploadError::ChecksumMismatch); }
        let record=PartRecord {number:n,size,sha256:digest};
        if let Some(old)=self.manifest.parts.get(&n) { return if old==&record {Ok(old.clone())} else {Err(UploadError::ConflictingPart(n))}; }
        self.store.put_part(&self.manifest.upload_id,n,&buf)?; self.manifest.parts.insert(n,record.clone()); self.persist()?; Ok(record)
    }
    pub fn reconcile(&self)->Result<(),UploadError> {
        for (n,record) in &self.manifest.parts { let mut r=self.store.read_part(&self.manifest.upload_id,*n)?; let (size,sha)=hash_reader(&mut r)?; if size!=record.size || sha!=record.sha256 { return Err(UploadError::ChecksumMismatch); } } Ok(())
    }
    pub fn complete(&mut self,expected_object_sha256:Option<&str>)->Result<(String,u64),UploadError> {
        self.ensure_open()?;
        let missing:Vec<u32>=(1..=self.manifest.expected_parts).filter(|n|!self.manifest.parts.contains_key(n)).collect(); if !missing.is_empty() {return Err(UploadError::Incomplete(missing));}
        self.reconcile()?; let mut whole=Sha256::new(); let mut total=0u64;
        for n in 1..=self.manifest.expected_parts { let mut r=self.store.read_part(&self.manifest.upload_id,n)?; let (size,sha)=hash_and_update(&mut r,&mut whole)?; let rec=&self.manifest.parts[&n]; if size!=rec.size||sha!=rec.sha256 {return Err(UploadError::ChecksumMismatch);} total+=size; }
        let digest=format!("{:x}",whole.finalize()); if expected_object_sha256.is_some_and(|v|v!=digest) {return Err(UploadError::ChecksumMismatch);}
        self.manifest.lifecycle=Lifecycle::Completed {sha256:digest.clone(),size:total}; self.persist()?; Ok((digest,total))
    }
    pub fn abort(&mut self)->Result<(),UploadError> { self.ensure_open()?; self.manifest.lifecycle=Lifecycle::Aborted; self.persist() }
}
fn hash_reader(r:&mut dyn Read)->Result<(u64,String),UploadError> { let mut h=Sha256::new(); let mut size=0; let mut b=[0u8;8192]; loop {let n=r.read(&mut b)?;if n==0{break;} size+=n as u64;h.update(&b[..n]);} Ok((size,format!("{:x}",h.finalize()))) }
fn hash_and_update(r:&mut dyn Read,whole:&mut Sha256)->Result<(u64,String),UploadError> { let mut part=Sha256::new(); let mut size=0; let mut b=[0u8;8192]; loop {let n=r.read(&mut b)?;if n==0{break;}size+=n as u64;part.update(&b[..n]);whole.update(&b[..n]);} Ok((size,format!("{:x}",part.finalize()))) }

#[cfg(test)] mod tests {
 use super::*; use std::io::Cursor;
 fn setup()->(tempfile::TempDir,UploadEngine<FilePartStore>) { let d=tempfile::tempdir().unwrap(); let s=FilePartStore::new(d.path().join("parts")).unwrap(); let e=UploadEngine::create("u",3,32,d.path().join("manifest.json"),s).unwrap(); (d,e) }
 #[test] fn reordered_retry_completion_and_recovery() { let (d,mut e)=setup(); for (n,b) in [(3,b"c".as_slice()),(1,b"a"),(2,b"b")] { e.put_part(n,&mut Cursor::new(b),None).unwrap(); } e.put_part(1,&mut Cursor::new(b"a"),None).unwrap(); let (sha,size)=e.complete(None).unwrap(); assert_eq!(size,3); drop(e); let s=FilePartStore::new(d.path().join("parts")).unwrap(); let recovered=UploadEngine::recover(d.path().join("manifest.json"),s).unwrap(); assert_eq!(recovered.manifest().lifecycle,Lifecycle::Completed{sha256:sha,size}); }
 #[test] fn rejects_incomplete_conflicts_corruption_and_bad_checksum() { let (_d,mut e)=setup(); assert!(matches!(e.complete(None),Err(UploadError::Incomplete(_)))); e.put_part(1,&mut Cursor::new(b"a"),None).unwrap(); assert!(matches!(e.put_part(1,&mut Cursor::new(b"x"),None),Err(UploadError::ConflictingPart(1)))); assert!(matches!(e.put_part(2,&mut Cursor::new(b"b"),Some("bad")),Err(UploadError::ChecksumMismatch))); }
}
