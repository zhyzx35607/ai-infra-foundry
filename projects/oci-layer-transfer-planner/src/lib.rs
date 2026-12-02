use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_DESCRIPTORS: usize = 100_000;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario { pub images: Vec<Image>, #[serde(default)] pub cache: Cache, pub planner: Planner }
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Image { pub name: String, pub manifest: Manifest }
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest { #[serde(rename="schemaVersion")] pub schema_version: u32, #[serde(rename="mediaType", default)] pub media_type: String, pub config: Descriptor, pub layers: Vec<Descriptor> }
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImageIndex { #[serde(rename="schemaVersion")] pub schema_version: u32, #[serde(rename="mediaType", default)] pub media_type: String, pub manifests: Vec<Descriptor> }
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Descriptor { #[serde(rename="mediaType")] pub media_type: String, pub digest: String, pub size: u64 }
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cache { #[serde(default)] pub digests: Vec<String> }
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Planner { pub concurrency: usize, pub bandwidth_bytes_per_sec: u64, #[serde(default)] pub max_retries: u32, #[serde(default)] pub progress_bytes: BTreeMap<String,u64>, #[serde(default)] pub cache_capacity_bytes: Option<u64>, #[serde(default)] pub pull_order: Vec<String> }
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LayerPlan { pub image: String, pub digest: String, pub size: u64, pub cache_hit: bool, pub resumed_bytes: u64, pub transfer_bytes: u64, pub attempts: u32 }
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImagePlan { pub name: String, pub cache_hits: usize, pub incremental_bytes: u64 }
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan { pub images: Vec<ImagePlan>, pub layers: Vec<LayerPlan>, pub unique_bytes: u64, pub shared_bytes: u64, pub cache_hit_bytes: u64, pub transferred_bytes: u64, pub estimated_seconds: f64, pub concurrency: usize, pub bandwidth_bytes_per_sec: u64 }

fn valid_digest(value: &str) -> bool { let Some(hex) = value.strip_prefix("sha256:") else { return false }; hex.len()==64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) }
impl Scenario {
    pub fn plan(&self) -> Result<Plan,String> {
        if self.images.is_empty() { return Err("images must not be empty".into()); }
        if self.planner.concurrency == 0 || self.planner.bandwidth_bytes_per_sec == 0 { return Err("concurrency and bandwidth_bytes_per_sec must be positive".into()); }
        let mut names=BTreeSet::new(); let mut all=BTreeMap::<String,u64>::new(); let mut count=0usize;
        for image in &self.images {
            if image.name.trim().is_empty() || !names.insert(image.name.clone()) { return Err("image names must be nonempty and unique".into()); }
            if image.manifest.schema_version != 2 { return Err(format!("{}: schemaVersion must be 2",image.name)); }
            for d in std::iter::once(&image.manifest.config).chain(image.manifest.layers.iter()) {
                count+=1; if count>MAX_DESCRIPTORS { return Err("descriptor count exceeds limit".into()); }
                if d.media_type.trim().is_empty() || !valid_digest(&d.digest) { return Err(format!("{}: invalid descriptor metadata",image.name)); }
                if let Some(old)=all.insert(d.digest.clone(),d.size) { if old!=d.size { return Err(format!("digest {} has conflicting sizes",d.digest)); } }
            }
        }
        for digest in self.cache.digests.iter().chain(self.planner.progress_bytes.keys()) { if !valid_digest(digest) { return Err(format!("invalid cache/progress digest {digest}")); } }
        for (digest,bytes) in &self.planner.progress_bytes { let size=*all.get(digest).ok_or_else(||format!("progress digest {digest} is not present in manifests"))?; if *bytes>size { return Err(format!("progress exceeds size for {digest}")); } }
        let mut order=if self.planner.pull_order.is_empty(){self.images.iter().map(|i|i.name.clone()).collect::<Vec<_>>()}else{self.planner.pull_order.clone()};
        if order.len()!=self.images.len() || order.iter().collect::<BTreeSet<_>>().len()!=self.images.len() || order.iter().any(|n|!names.contains(n)) { return Err("pull_order must contain every image exactly once".into()); }
        let by_name:BTreeMap<_,_>=self.images.iter().map(|i|(i.name.as_str(),i)).collect();
        let mut cache:BTreeSet<String>=self.cache.digests.iter().cloned().collect(); let mut lru=VecDeque::<String>::new();
        let mut layers=Vec::new(); let mut per=BTreeMap::<String,(usize,u64)>::new(); let mut fetched=BTreeSet::new(); let mut unique=0u64; let mut total=0u64;
        for name in order.drain(..) { let image=by_name[name.as_str()]; let entry=per.entry(name.clone()).or_default();
            for d in &image.manifest.layers {
                let first=fetched.insert(d.digest.clone()); if first { unique=unique.checked_add(d.size).ok_or("byte total overflow")?; }
                let hit=cache.contains(&d.digest); let progress=self.planner.progress_bytes.get(&d.digest).copied().unwrap_or(0).min(d.size); let remaining=if hit {0} else {d.size-progress};
                let transfer=if hit {0}else{remaining.checked_mul(1+u64::from(self.planner.max_retries)).ok_or("retry byte total overflow")?}; total=total.checked_add(transfer) .ok_or("byte total overflow")?;
                if hit { entry.0+=1; }
                entry.1=entry.1.checked_add(if hit {0}else{remaining}).ok_or("byte total overflow")?;
                layers.push(LayerPlan{image:name.clone(),digest:d.digest.clone(),size:d.size,cache_hit:hit,resumed_bytes:if hit {d.size}else{progress},transfer_bytes:transfer,attempts:if remaining==0||hit {0}else{1+self.planner.max_retries}});
                if !hit { cache.insert(d.digest.clone()); lru.retain(|v|v!=&d.digest); lru.push_back(d.digest.clone()); }
                if let Some(cap)=self.planner.cache_capacity_bytes { let mut cached:u64=cache.iter().filter_map(|d|all.get(d).copied()).sum(); while cached>cap { if let Some(evicted)=lru.pop_front(){if cache.remove(&evicted){cached=cached.saturating_sub(all[&evicted]);}}else{break;} } }
            }
        }
        let image_plans=self.images.iter().map(|i|{let (h,b)=per.get(&i.name).copied().unwrap_or_default();ImagePlan{name:i.name.clone(),cache_hits:h,incremental_bytes:b}}).collect();
        let wall=total as f64/self.planner.bandwidth_bytes_per_sec as f64;
        let shared_bytes=all.iter().filter(|(digest,_)|self.images.iter().flat_map(|i|i.manifest.layers.iter()).filter(|d|&d.digest==*digest).count()>1).map(|(_,s)|*s).sum();
        Ok(Plan{images:image_plans,layers,unique_bytes:unique,shared_bytes,cache_hit_bytes:self.cache.digests.iter().filter_map(|d|all.get(d)).copied().sum(),transferred_bytes:total,estimated_seconds:wall,concurrency:self.planner.concurrency,bandwidth_bytes_per_sec:self.planner.bandwidth_bytes_per_sec})
    }
}
pub fn parse_bounded(bytes:&[u8])->Result<Scenario,String>{ if bytes.len()>MAX_INPUT_BYTES{return Err("input exceeds 8 MiB limit".into());} serde_json::from_slice(bytes).map_err(|e|format!("invalid scenario JSON: {e}")) }
pub fn parse_manifest_bounded(bytes:&[u8])->Result<Manifest,String>{if bytes.len()>MAX_INPUT_BYTES{return Err("input exceeds 8 MiB limit".into());}let m:Manifest=serde_json::from_slice(bytes).map_err(|e|format!("invalid manifest JSON: {e}"))?;if m.schema_version!=2{return Err("schemaVersion must be 2".into());}for d in std::iter::once(&m.config).chain(m.layers.iter()){if d.media_type.trim().is_empty()||!valid_digest(&d.digest){return Err("invalid descriptor metadata".into());}}Ok(m)}
pub fn parse_index_bounded(bytes:&[u8])->Result<ImageIndex,String>{if bytes.len()>MAX_INPUT_BYTES{return Err("input exceeds 8 MiB limit".into());}let index:ImageIndex=serde_json::from_slice(bytes).map_err(|e|format!("invalid index JSON: {e}"))?;if index.schema_version!=2||index.manifests.len()>MAX_DESCRIPTORS{return Err("invalid schemaVersion or descriptor count".into());}for d in &index.manifests{if d.media_type.trim().is_empty()||!valid_digest(&d.digest){return Err("invalid descriptor metadata".into());}}Ok(index)}

#[cfg(test)]
mod tests { use super::*;
fn scenario()->Scenario { let d=|n:char,size|Descriptor{media_type:"application/vnd.oci.image.layer.v1.tar".into(),digest:format!("sha256:{}",n.to_string().repeat(64)),size}; let a=d('a',100); let b=d('b',50); Scenario{images:vec![Image{name:"one".into(),manifest:Manifest{schema_version:2,media_type:String::new(),config:d('c',1),layers:vec![a.clone(),b.clone()]}},Image{name:"two".into(),manifest:Manifest{schema_version:2,media_type:String::new(),config:d('d',1),layers:vec![a]}}],cache:Cache::default(),planner:Planner{concurrency:2,bandwidth_bytes_per_sec:100,max_retries:0,progress_bytes:BTreeMap::new(),cache_capacity_bytes:None,pull_order:vec![]}} }
#[test] fn counts_unique_shared_and_repeated_transfer(){let p=scenario().plan().unwrap();assert_eq!(p.unique_bytes,150);assert_eq!(p.shared_bytes,100);assert_eq!(p.transferred_bytes,150);}
#[test] fn rejects_bad_digest(){let mut s=scenario();s.images[0].manifest.layers[0].digest="sha256:bad".into();assert!(s.plan().is_err());}
}
