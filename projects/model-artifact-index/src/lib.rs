use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs::{self, File}, io::{self, Read}, path::{Component, Path, PathBuf}, time::UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRecord { pub path: String, pub size: u64, pub modified_ns: u128, pub sha256: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic { pub kind: String, pub path: String, pub message: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report { pub files: Vec<FileRecord>, pub manifests: BTreeMap<String, serde_json::Value>, pub diagnostics: Vec<Diagnostic>, pub reused_hashes: usize }
#[derive(Clone, Debug)]
pub struct ScanOptions { pub max_depth: usize, pub max_bytes: u64, pub follow_symlinks: bool, pub chunk_size: usize }
impl Default for ScanOptions { fn default()->Self { Self { max_depth: 32, max_bytes: 1<<40, follow_symlinks: false, chunk_size: 64*1024 } } }
#[derive(Clone, Debug)]
pub struct Index { pub files: BTreeMap<String,FileRecord> }
impl Index { pub fn empty()->Self { Self{files:BTreeMap::new()} } pub fn load(p:&Path)->io::Result<Self>{if !p.exists(){return Ok(Self::empty())}let b=fs::read(p)?;serde_json::from_slice(&b).map_err(io::Error::other)} pub fn save(&self,p:&Path)->io::Result<()> {fs::write(p,serde_json::to_vec_pretty(self).map_err(io::Error::other)?) } }
impl Serialize for Index { fn serialize<S:serde::Serializer>(&self,s:S)->Result<S::Ok,S::Error>{self.files.serialize(s)} }
impl<'de> Deserialize<'de> for Index { fn deserialize<D:serde::Deserializer<'de>>(d:D)->Result<Self,D::Error>{Ok(Self{files:BTreeMap::deserialize(d)?})} }

pub fn scan(root:&Path, previous:&Index, opts:&ScanOptions)->io::Result<(Report,Index)> {
 if opts.chunk_size==0{return Err(io::Error::new(io::ErrorKind::InvalidInput,"chunk size must be positive"))}
 let root=fs::canonicalize(root)?; let mut paths=Vec::new();let mut diagnostics=Vec::new();let mut visited=BTreeSet::new();walk(&root,&root,0,opts,&mut visited,&mut paths,&mut diagnostics)?;paths.sort();let mut files=Vec::new();let mut manifests=BTreeMap::new();let mut used=0;let mut total=0u64;
 for (path,full) in paths { let meta=fs::metadata(&full)?;let size=meta.len();total=total.checked_add(size).ok_or_else(||io::Error::other("byte count overflow"))?;if total>opts.max_bytes { diagnostics.push(Diagnostic{kind:"byte_limit".into(),path:path.clone(),message:format!("scan byte limit {} exceeded",opts.max_bytes)});break; } let modified_ns=meta.modified().ok().and_then(|t|t.duration_since(UNIX_EPOCH).ok()).map_or(0,|d|d.as_nanos());let rec=if let Some(old)=previous.files.get(&path).filter(|r|r.size==size&&r.modified_ns==modified_ns){used+=1;old.clone()}else{FileRecord{path:path.clone(),size,modified_ns,sha256:hash_file(&full,opts.chunk_size)?}};
  if is_manifest(&path){match fs::read(&full).and_then(|b|serde_json::from_slice::<serde_json::Value>(&b).map_err(io::Error::other)){Ok(v)=>{manifests.insert(path.clone(),v);},Err(e)=>diagnostics.push(Diagnostic{kind:"malformed_manifest".into(),path:path.clone(),message:e.to_string()})}}
  files.push(rec);
 }
 let shard_names: BTreeSet<String>=files.iter().map(|f|f.path.clone()).collect();for (manifest,value) in &manifests {for reference in shard_refs(value){if !shard_names.contains(&reference){diagnostics.push(Diagnostic{kind:"missing_shard".into(),path:manifest.clone(),message:format!("referenced shard not found: {reference}")});}}}
 diagnostics.sort_by(|a,b|(&a.path,&a.kind,&a.message).cmp(&(&b.path,&b.kind,&b.message)));let next=Index{files:files.iter().cloned().map(|f|(f.path.clone(),f)).collect()};Ok((Report{files,manifests,diagnostics,reused_hashes:used},next))
}
fn walk(root:&Path,dir:&Path,depth:usize,o:&ScanOptions,seen:&mut BTreeSet<PathBuf>,out:&mut Vec<(String,PathBuf)>,ds:&mut Vec<Diagnostic>)->io::Result<()> {
 if depth>o.max_depth {ds.push(Diagnostic{kind:"depth_limit".into(),path:rel(root,dir),message:format!("maximum depth {} exceeded",o.max_depth)});return Ok(())}
 let canonical=fs::canonicalize(dir)?;if !seen.insert(canonical){ds.push(Diagnostic{kind:"symlink_loop".into(),path:rel(root,dir),message:"directory already visited".into()});return Ok(())}
 let mut entries=fs::read_dir(dir)?.collect::<Result<Vec<_>,_>>()?;entries.sort_by_key(|e|e.file_name());for e in entries {let p=e.path();let ty=e.file_type()?;if ty.is_symlink(){if !o.follow_symlinks{ds.push(Diagnostic{kind:"symlink_skipped".into(),path:rel(root,&p),message:"symlink traversal disabled".into()});continue;}let target=fs::metadata(&p)?;if target.is_dir(){walk(root,&p,depth+1,o,seen,out,ds)?}else if target.is_file(){out.push((rel(root,&p),p));}continue;}if ty.is_dir(){walk(root,&p,depth+1,o,seen,out,ds)?}else if ty.is_file(){out.push((rel(root,&p),p));}}
 Ok(())
}
fn rel(root:&Path,p:&Path)->String {let s=p.strip_prefix(root).unwrap_or(p).components().filter_map(|c|if let Component::Normal(x)=c{Some(x.to_string_lossy())}else{None}).collect::<Vec<_>>().join("/");s}
fn is_manifest(p:&str)->bool{p.ends_with(".json")&&(p.ends_with("model.safetensors.index.json")||p.ends_with("pytorch_model.bin.index.json")||p.ends_with("config.json")||p.ends_with("model_index.json"))}
fn shard_refs(v:&serde_json::Value)->Vec<String>{let mut out=BTreeSet::new();if let Some(w)=v.get("weight_map").and_then(|x|x.as_object()){for value in w.values().filter_map(|x|x.as_str()){out.insert(value.to_owned());}}if let Some(s)=v.get("shards").and_then(|x|x.as_array()){for value in s.iter().filter_map(|x|x.get("filename").or_else(||x.get("file_name")).and_then(|x|x.as_str())){out.insert(value.to_owned());}}out.into_iter().collect()}
fn hash_file(path:&Path,chunk:usize)->io::Result<String>{let mut f=File::open(path)?;let mut h=Sha256::new();let mut buf=vec![0;chunk];loop{let n=f.read(&mut buf)?;if n==0{break}h.update(&buf[..n]);}Ok(hex::encode(h.finalize()))}
pub fn verify(report:&Report)->bool {report.diagnostics.iter().all(|d|d.kind!="malformed_manifest"&&d.kind!="missing_shard"&&d.kind!="byte_limit"&&d.kind!="depth_limit")}
#[cfg(test)]mod tests{use super::*;use tempfile::tempdir;#[test]fn scans_incrementally_and_reports_bad_metadata(){let t=tempdir().unwrap();fs::write(t.path().join("model.safetensors.index.json"),r#"{"weight_map":{"a":"part-1.safetensors","b":"missing.safetensors"}}"#).unwrap();fs::write(t.path().join("part-1.safetensors"),b"weights").unwrap();let o=ScanOptions::default();let(r,i)=scan(t.path(),&Index::empty(),&o).unwrap();assert!(r.diagnostics.iter().any(|d|d.kind=="missing_shard"));assert!(!verify(&r));let(r2,_)=scan(t.path(),&i,&o).unwrap();assert_eq!(r2.reused_hashes,2);fs::write(t.path().join("part-1.safetensors"),b"changed").unwrap();let(r3,_)=scan(t.path(),&i,&o).unwrap();assert!(r3.files.iter().find(|f|f.path=="part-1.safetensors").unwrap().sha256!=r.files.iter().find(|f|f.path=="part-1.safetensors").unwrap().sha256);}
#[test]fn truncated_and_symlink_loop_fail_bounded(){let t=tempdir().unwrap();fs::write(t.path().join("model.safetensors.index.json"),b"{").unwrap();#[cfg(unix)]std::os::unix::fs::symlink(t.path(),t.path().join("loop")).unwrap();let mut o=ScanOptions::default();o.follow_symlinks=true;let(r,_)=scan(t.path(),&Index::empty(),&o).unwrap();assert!(r.diagnostics.iter().any(|d|d.kind=="malformed_manifest"));#[cfg(unix)]assert!(r.diagnostics.iter().any(|d|d.kind=="symlink_loop"));}
#[test]fn json_report_is_stable(){let t=tempdir().unwrap();fs::write(t.path().join("x"),b"x").unwrap();let(r,_)=scan(t.path(),&Index::empty(),&ScanOptions::default()).unwrap();assert_eq!(serde_json::to_vec(&r).unwrap(),serde_json::to_vec(&r).unwrap());}}
