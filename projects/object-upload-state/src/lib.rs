use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::{File, OpenOptions}, io::{Read, Seek, SeekFrom, Write}, path::Path};

pub const MODEL_VERSION: u16 = 1;
pub const DEFAULT_REPLAY_LIMIT: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadStatus { Initiated, Uploading, Completing, Completed, Aborted, CompletionUnknown }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartState { pub number: u32, pub size: u64, pub checksum: String, pub etag: Option<String>, pub attempts: u32, pub acknowledged: bool }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadState { pub version: u16, pub upload_id: String, pub idempotency_key: String, pub status: UploadStatus, pub parts: BTreeMap<u32, PartState>, pub completion_attempts: u32 }
impl UploadState {
    pub fn new(upload_id: impl Into<String>, idempotency_key: impl Into<String>) -> Self { Self { version: MODEL_VERSION, upload_id: upload_id.into(), idempotency_key: idempotency_key.into(), status: UploadStatus::Initiated, parts: BTreeMap::new(), completion_attempts: 0 } }
    pub fn add_part(&mut self, number: u32, size: u64, checksum: impl Into<String>) -> Result<(), Error> {
        if !matches!(self.status, UploadStatus::Initiated | UploadStatus::Uploading) || number == 0 { return Err(Error::IllegalTransition("part registration".into())); }
        let checksum = checksum.into(); if checksum.is_empty() { return Err(Error::Invalid("empty checksum".into())); }
        if let Some(old) = self.parts.get(&number) { if old.size == size && old.checksum == checksum { return Ok(()); } return Err(Error::Conflict(format!("part {number} differs"))); }
        self.parts.insert(number, PartState { number, size, checksum, etag: None, attempts: 0, acknowledged: false }); self.status = UploadStatus::Uploading; Ok(())
    }
    pub fn begin_part_attempt(&mut self, number: u32) -> Result<(), Error> { let p = self.parts.get_mut(&number).ok_or_else(|| Error::Invalid(format!("unknown part {number}")))?; if p.acknowledged { return Ok(()); } p.attempts = p.attempts.saturating_add(1); Ok(()) }
    pub fn acknowledge_part(&mut self, number: u32, checksum: &str, etag: impl Into<String>) -> Result<(), Error> {
        let p = self.parts.get_mut(&number).ok_or_else(|| Error::Invalid(format!("unknown part {number}")))?;
        if p.checksum != checksum { return Err(Error::ChecksumMismatch { expected: p.checksum.clone(), actual: checksum.into() }); }
        let etag = etag.into(); if p.acknowledged { if p.etag.as_deref() == Some(&etag) { return Ok(()); } return Err(Error::Conflict(format!("part {number} acknowledgement differs"))); }
        p.acknowledged = true; p.etag = Some(etag); Ok(())
    }
    pub fn begin_completion(&mut self) -> Result<(), Error> { if !matches!(self.status, UploadStatus::Uploading | UploadStatus::CompletionUnknown) || self.parts.is_empty() || self.parts.values().any(|p| !p.acknowledged) { return Err(Error::IllegalTransition("completion requires all parts acknowledged".into())); } self.status = UploadStatus::Completing; self.completion_attempts = self.completion_attempts.saturating_add(1); Ok(()) }
    pub fn completion_result(&mut self, result: CompletionResult) -> Result<(), Error> { if self.status != UploadStatus::Completing { return Err(Error::IllegalTransition("completion result without attempt".into())); } self.status = match result { CompletionResult::Succeeded => UploadStatus::Completed, CompletionResult::Rejected => UploadStatus::Aborted, CompletionResult::Ambiguous => UploadStatus::CompletionUnknown }; Ok(()) }
    pub fn abort(&mut self) -> Result<(), Error> { if matches!(self.status, UploadStatus::Completed | UploadStatus::Aborted) { return Err(Error::IllegalTransition("terminal upload".into())); } self.status = UploadStatus::Aborted; Ok(()) }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum CompletionResult { Succeeded, Rejected, Ambiguous }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum FailureClass { Transient, Permanent, AmbiguousCompletion }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum RetryAction { RetryPart, RetryCompletion, InspectRemoteState, Stop }
pub fn plan_retry(class: FailureClass, attempts: u32, max_attempts: u32) -> RetryAction { match class { FailureClass::Permanent => RetryAction::Stop, FailureClass::AmbiguousCompletion => RetryAction::InspectRemoteState, FailureClass::Transient if attempts < max_attempts => RetryAction::RetryPart, FailureClass::Transient => RetryAction::Stop } }
#[derive(Debug, Clone, Serialize, Deserialize)] struct Record { version: u16, sequence: u64, idempotency_key: String, state: UploadState }
#[derive(Debug, Clone)] pub struct Recovery { pub state: Option<UploadState>, pub records: usize, pub truncated_tail: bool }
#[derive(Debug)] pub enum Error { Io(std::io::Error), Invalid(String), IllegalTransition(String), Conflict(String), ChecksumMismatch { expected: String, actual: String }, Corrupt { offset: u64, reason: String }, ReplayLimit(usize) }
impl std::fmt::Display for Error { fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { write!(f,"{self:?}") } } impl std::error::Error for Error {} impl From<std::io::Error> for Error { fn from(e:std::io::Error)->Self { Self::Io(e) } }
fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }
fn encode_record(sequence: u64, state: &UploadState) -> Result<Vec<u8>, Error> { let body = serde_json::to_vec(&Record { version: MODEL_VERSION, sequence, idempotency_key: state.idempotency_key.clone(), state: state.clone() }).map_err(|e| Error::Invalid(e.to_string()))?; let line = serde_json::json!({"record": body, "sha256": digest(&body)}); let mut out=serde_json::to_vec(&line).map_err(|e|Error::Invalid(e.to_string()))?; out.push(b'\n'); Ok(out) }
pub struct Journal { file: File, path: std::path::PathBuf, next_sequence: u64 }
impl Journal {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> { let path=path.as_ref().to_path_buf(); let recovery=recover(&path, DEFAULT_REPLAY_LIMIT)?; let file=OpenOptions::new().create(true).read(true).append(true).open(&path)?; Ok(Self { file, path, next_sequence: recovery.records as u64 + 1 }) }
    pub fn append(&mut self, state: &UploadState) -> Result<(), Error> { if state.version != MODEL_VERSION || state.idempotency_key.is_empty() { return Err(Error::Invalid("unsupported model or empty idempotency key".into())); } self.file.write_all(&encode_record(self.next_sequence,state)?)?; self.file.sync_data()?; self.next_sequence += 1; Ok(()) }
    pub fn path(&self)->&Path { &self.path }
}
pub fn recover(path: impl AsRef<Path>, max_records: usize) -> Result<Recovery, Error> {
    let mut file=match File::open(path.as_ref()) { Ok(f)=>f, Err(e) if e.kind()==std::io::ErrorKind::NotFound => return Ok(Recovery{state:None,records:0,truncated_tail:false}), Err(e)=>return Err(e.into()) };
    let mut data=Vec::new(); file.read_to_end(&mut data)?; let mut offset=0usize; let mut records=0usize; let mut last: Option<UploadState>=None; let mut truncated=false;
    while offset < data.len() { let rel=data[offset..].iter().position(|b|*b==b'\n'); let end=match rel {Some(n)=>offset+n,None=>{truncated=true; break}}; let line=&data[offset..end];
        let parsed: serde_json::Value=serde_json::from_slice(line).map_err(|e|Error::Corrupt{offset:offset as u64,reason:e.to_string()})?;
        let body=parsed.get("record").and_then(|v|v.as_array()).ok_or_else(||Error::Corrupt{offset:offset as u64,reason:"missing record bytes".into()})?.iter().map(|v|v.as_u64().map(|n|n as u8).ok_or_else(||Error::Corrupt{offset:offset as u64,reason:"invalid record byte".into()})).collect::<Result<Vec<_>,_>>()?;
        let expected=parsed.get("sha256").and_then(|v|v.as_str()).ok_or_else(||Error::Corrupt{offset:offset as u64,reason:"missing checksum".into()})?; if digest(&body)!=expected { return Err(Error::Corrupt{offset:offset as u64,reason:"checksum mismatch".into()}); }
        let rec:Record=serde_json::from_slice(&body).map_err(|e|Error::Corrupt{offset:offset as u64,reason:e.to_string()})?; if rec.version!=MODEL_VERSION || rec.state.version!=MODEL_VERSION || rec.sequence != records as u64 + 1 { return Err(Error::Corrupt{offset:offset as u64,reason:"version or sequence mismatch".into()}); }
        if let Some(prev)=&last { if prev.idempotency_key!=rec.idempotency_key || prev.upload_id!=rec.state.upload_id { return Err(Error::Corrupt{offset:offset as u64,reason:"upload identity changed".into()}); } }
        last=Some(rec.state); records+=1; if records>max_records { return Err(Error::ReplayLimit(max_records)); } offset=end+1;
    }
    if truncated { let mut f=OpenOptions::new().write(true).open(path.as_ref())?; f.set_len(offset as u64)?; f.seek(SeekFrom::Start(offset as u64))?; f.sync_data()?; }
    Ok(Recovery{state:last,records,truncated_tail:truncated})
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn crash_recovery_fixtures() { let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("journal"); let mut s=UploadState::new("u1","key1"); s.add_part(1,10,"sum").unwrap(); s.acknowledge_part(1,"sum","etag").unwrap(); {let mut j=Journal::open(&path).unwrap();j.append(&s).unwrap();} {let mut f=OpenOptions::new().append(true).open(&path).unwrap();f.write_all(b"{torn").unwrap();} let recovered=recover(&path,10).unwrap(); assert!(recovered.truncated_tail); assert_eq!(recovered.state.unwrap(),s); assert_eq!(recover(&path,10).unwrap().records,1); }
    #[test] fn duplicate_ack_checksum_completion_and_retry() { let mut s=UploadState::new("u","k");s.add_part(1,1,"good").unwrap();assert!(s.acknowledge_part(1,"bad","e").is_err());s.acknowledge_part(1,"good","e").unwrap();s.acknowledge_part(1,"good","e").unwrap();s.begin_completion().unwrap();s.completion_result(CompletionResult::Ambiguous).unwrap();assert_eq!(plan_retry(FailureClass::AmbiguousCompletion,1,3),RetryAction::InspectRemoteState);assert_eq!(s.status,UploadStatus::CompletionUnknown); }
}
