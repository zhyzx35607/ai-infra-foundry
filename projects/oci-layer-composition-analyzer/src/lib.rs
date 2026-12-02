use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs, path::{Path, PathBuf}};

#[derive(Clone, Debug)]
pub struct Limits { pub max_metadata_bytes: u64, pub max_images: usize, pub max_layers: usize }
impl Default for Limits { fn default() -> Self { Self { max_metadata_bytes: 4 * 1024 * 1024, max_images: 512, max_layers: 4096 } } }

#[derive(Debug, Serialize)]
pub struct Report { pub images: Vec<ImageReport>, pub layers: Vec<LayerReport>, pub fleet: FleetReport, pub diagnostics: Vec<String>, #[serde(skip_serializing_if="Option::is_none")] pub comparison: Option<Comparison> }
#[derive(Debug, Serialize)]
pub struct ImageReport { pub name: String, pub manifest_digest: String, pub compressed_bytes: u64, pub unique_bytes: u64, pub layers: usize }
#[derive(Debug, Serialize)]
pub struct LayerReport { pub digest: String, pub size: u64, pub image_count: usize, pub images: Vec<String>, pub duplicate_bytes: u64 }
#[derive(Debug, Serialize)]
pub struct FleetReport { pub total_referenced_bytes: u64, pub deduplicated_bytes: u64, pub unique_payload_bytes: u64, pub duplicate_bytes: u64 }
#[derive(Debug, Serialize)]
pub struct Comparison { pub from: String, pub to: String, pub added: Vec<LayerDelta>, pub removed: Vec<LayerDelta>, pub changed: Vec<LayerDelta>, pub byte_delta: i128 }
#[derive(Clone, Debug, Serialize)]
pub struct LayerDelta { pub digest: String, pub size: u64 }

#[derive(Deserialize)]
struct Index { #[serde(default)] manifests: Vec<Descriptor> }
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Descriptor { media_type: String, digest: String, size: u64, #[serde(default)] platform: Option<Platform>, #[serde(default)] annotations: BTreeMap<String,String> }
#[derive(Clone, Deserialize, Default)]
struct Platform { architecture: String, os: String, #[serde(default)] variant: Option<String> }
#[derive(Deserialize)]
struct Manifest { config: Descriptor, #[serde(default)] layers: Vec<Descriptor> }
#[derive(Deserialize)]
struct Config { #[serde(default)] rootfs: RootFs }
#[derive(Deserialize, Default)]
struct RootFs { #[serde(default)] diff_ids: Vec<String>, #[serde(default)] r#type: String }
#[derive(Clone)]
struct ImageData { name:String, manifest_digest:String, layers:Vec<LayerDelta> }

fn read_bounded(path:&Path, limit:u64)->Result<Vec<u8>,String>{
 let meta=fs::metadata(path).map_err(|e|format!("{}: {e}",path.display()))?;
 if meta.len()>limit{return Err(format!("{}: input exceeds byte limit ({ } > {limit})",path.display(),meta.len()));}
 fs::read(path).map_err(|e|format!("{}: {e}",path.display()))
}
fn valid_digest(s:&str)->bool { let Some(hex)=s.strip_prefix("sha256:") else{return false}; hex.len()==64 && hex.bytes().all(|b|b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) }
fn verify(path:&Path,digest:&str,size:u64,limit:u64)->Result<Vec<u8>,String>{
 if !valid_digest(digest){return Err(format!("invalid digest {digest}"));}
 let data=read_bounded(path,limit)?;
 if data.len() as u64!=size{return Err(format!("{}: descriptor size mismatch",path.display()));}
 let actual=format!("sha256:{:x}",Sha256::digest(&data));
 if actual!=digest{return Err(format!("{}: digest mismatch: expected {digest}, got {actual}",path.display()));}
 Ok(data)
}
fn blob_path(root:&Path,digest:&str)->Result<PathBuf,String>{
 if !valid_digest(digest){return Err(format!("invalid digest {digest}"));}
 Ok(root.join("blobs/sha256").join(&digest[7..]))
}
fn image_name(d:&Descriptor,i:usize)->String{d.annotations.get("org.opencontainers.image.ref.name").cloned().or_else(||d.platform.as_ref().map(|p|format!("{}-{}{}",p.os,p.architecture,p.variant.as_ref().map(|v|format!("-{v}")).unwrap_or_default()))).unwrap_or_else(||format!("image-{i}"))}

pub fn analyze(layout:&Path,limits:&Limits,compare:Option<(&str,&str)>)->Result<Report,String>{
 let index_path=layout.join("index.json"); let bytes=read_bounded(&index_path,limits.max_metadata_bytes)?;
 let index:Index=serde_json::from_slice(&bytes).map_err(|e|format!("index.json: {e}"))?;
 if index.manifests.len()>limits.max_images{return Err(format!("image count {} exceeds limit {}",index.manifests.len(),limits.max_images));}
 let mut diagnostics=Vec::new(); let mut images=Vec::new(); let mut all=BTreeMap::<String,(u64,BTreeSet<String>)>::new();
 let mut layer_total=0usize;
 for (i,d) in index.manifests.iter().enumerate(){
  if !d.media_type.contains("image.manifest")&&!d.media_type.contains("image.index"){diagnostics.push(format!("{}: unsupported descriptor media type {}",image_name(d,i),d.media_type));continue}
  let name=image_name(d,i); let mp=blob_path(layout,&d.digest)?;
  let mb=verify(&mp,&d.digest,d.size,limits.max_metadata_bytes)?;
  if d.media_type.contains("image.index") { diagnostics.push(format!("{name}: nested image index is unsupported")); continue; }
  let m:Manifest=serde_json::from_slice(&mb).map_err(|e|format!("{name}: manifest: {e}"))?;
  let cp=blob_path(layout,&m.config.digest)?;
  let cb=verify(&cp,&m.config.digest,m.config.size,limits.max_metadata_bytes)?;
  let config:Config=serde_json::from_slice(&cb).map_err(|e|format!("{name}: config: {e}"))?;
  if config.rootfs.r#type!="layers"{diagnostics.push(format!("{name}: config rootfs.type is not layers"));}
  if config.rootfs.diff_ids.len()!=m.layers.len(){diagnostics.push(format!("{name}: diff_ids count does not match manifest layer count"));}
  let mut layers=Vec::new();
  for ld in &m.layers {
   layer_total+=1; if layer_total>limits.max_layers{return Err(format!("layer count exceeds limit {}",limits.max_layers));}
   if !valid_digest(&ld.digest){return Err(format!("{name}: invalid layer digest {}",ld.digest));}
   let entry=all.entry(ld.digest.clone()).or_insert((ld.size,BTreeSet::new()));
   if entry.0!=ld.size{return Err(format!("{name}: inconsistent size for {}",ld.digest));}
   entry.1.insert(name.clone()); layers.push(LayerDelta{digest:ld.digest.clone(),size:ld.size});
  }
  images.push(ImageData{name,manifest_digest:d.digest.clone(),layers});
 }
 let mut layer_reports=Vec::new(); let mut total=0u64; let mut dedup=0u64;
 for (digest,(size,names)) in &all { total=total.saturating_add(size.saturating_mul(names.len() as u64)); dedup=dedup.saturating_add(*size); layer_reports.push(LayerReport{digest:digest.clone(),size:*size,image_count:names.len(),images:names.iter().cloned().collect(),duplicate_bytes:size.saturating_mul(names.len().saturating_sub(1) as u64)}); }
 layer_reports.sort_by(|a,b|b.duplicate_bytes.cmp(&a.duplicate_bytes).then_with(||a.digest.cmp(&b.digest)));
 let image_reports=images.iter().map(|im|{let total=im.layers.iter().map(|l|l.size).sum::<u64>();let unique=im.layers.iter().filter(|l|all.get(&l.digest).is_some_and(|(_,n)|n.len()==1)).map(|l|l.size).sum();ImageReport{name:im.name.clone(),manifest_digest:im.manifest_digest.clone(),compressed_bytes:total,unique_bytes:unique,layers:im.layers.len()}}).collect();
 let comparison=compare.map(|(from,to)|compare_images(&images,from,to)).transpose()?;
 Ok(Report{images:image_reports,layers:layer_reports,fleet:FleetReport{total_referenced_bytes:total,deduplicated_bytes:dedup,unique_payload_bytes:dedup,duplicate_bytes:total.saturating_sub(dedup)},diagnostics,comparison})
}
fn compare_images(images:&[ImageData],from:&str,to:&str)->Result<Comparison,String>{
 let a=images.iter().find(|i|i.name==from).ok_or_else(||format!("comparison image not found: {from}"))?;let b=images.iter().find(|i|i.name==to).ok_or_else(||format!("comparison image not found: {to}"))?;
 let am:BTreeMap<_,_>=a.layers.iter().map(|l|(l.digest.as_str(),l.size)).collect();let bm:BTreeMap<_,_>=b.layers.iter().map(|l|(l.digest.as_str(),l.size)).collect();
 let added=bm.iter().filter(|(d,_)|!am.contains_key(**d)).map(|(d,s)|LayerDelta{digest:(*d).to_string(),size:*s}).collect::<Vec<_>>();let removed=am.iter().filter(|(d,_)|!bm.contains_key(**d)).map(|(d,s)|LayerDelta{digest:(*d).to_string(),size:*s}).collect::<Vec<_>>();
 let changed=am.iter().filter_map(|(d,s)|bm.get(d).filter(|v|*v!=s).map(|v|LayerDelta{digest:(*d).to_string(),size:*v})).collect();
 let byte_delta=b.layers.iter().map(|l|l.size as i128).sum::<i128>()-a.layers.iter().map(|l|l.size as i128).sum::<i128>(); Ok(Comparison{from:from.into(),to:to.into(),added,removed,changed,byte_delta})
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn fixture_accounts_for_reuse_and_rejects_limits_and_bad_digests(){
  let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/shared");
  let report=analyze(&root,&Limits::default(),Some(("alpha","beta"))).unwrap();
  assert_eq!(report.fleet.total_referenced_bytes,310);
  assert_eq!(report.fleet.deduplicated_bytes,210);
  assert_eq!(report.layers[0].duplicate_bytes,100);
  assert_eq!(report.comparison.unwrap().byte_delta,30);
  let limits=Limits{max_metadata_bytes:8,..Limits::default()};
  assert!(analyze(&root,&limits,None).unwrap_err().contains("exceeds byte limit"));
  assert!(!valid_digest("sha256:GGGG"));
 }
}
