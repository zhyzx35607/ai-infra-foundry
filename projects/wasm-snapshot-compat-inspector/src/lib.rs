use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest { pub schema_version: u32, pub module: ModuleIdentity, pub runtime: Runtime, pub imports: Vec<Import>, pub memory: Memory, pub snapshot_version: u32 }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModuleIdentity { pub sha256: String, pub name: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Runtime { pub engine: String, pub engine_version: String, pub abi: String, pub features: Vec<String> }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Import { pub module: String, pub name: String, pub kind: String, pub abi: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Memory { pub pages: u64, pub maximum_pages: u64, pub shared: bool, pub memory64: bool }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status { Compatible, CompatibleWithDrift, Incompatible }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding { pub rule: String, pub severity: String, pub field: String, pub snapshot: String, pub target: String, pub reason: String }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report { pub schema_version: u32, pub status: Status, pub findings: Vec<Finding> }

#[derive(Debug)]
pub enum InspectError { Io(std::io::Error), TooLarge, Json(serde_json::Error), Invalid(String) }
impl std::fmt::Display for InspectError { fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { match self { Self::Io(e)=>write!(f,"I/O error: {e}"), Self::TooLarge=>write!(f,"input exceeds configured byte limit"), Self::Json(e)=>write!(f,"invalid manifest JSON: {e}"), Self::Invalid(e)=>write!(f,"invalid manifest: {e}") } } }
impl std::error::Error for InspectError {}
pub fn read_manifest(path: &Path, max_bytes: usize) -> Result<Manifest, InspectError> {
    let metadata=fs::metadata(path).map_err(InspectError::Io)?;
    if metadata.len() > max_bytes as u64 { return Err(InspectError::TooLarge); }
    let data=fs::read(path).map_err(InspectError::Io)?;
    if data.len()>max_bytes { return Err(InspectError::TooLarge); }
    let m: Manifest=serde_json::from_slice(&data).map_err(InspectError::Json)?;
    validate(&m)?; Ok(m)
}
fn validate(m:&Manifest)->Result<(),InspectError> {
    if m.schema_version!=1 { return Err(InspectError::Invalid("schema_version must be 1".into())); }
    if m.module.sha256.len()!=64 || !m.module.sha256.bytes().all(|b|b.is_ascii_hexdigit()) { return Err(InspectError::Invalid("module.sha256 must contain 64 hexadecimal characters".into())); }
    if m.memory.pages>m.memory.maximum_pages { return Err(InspectError::Invalid("memory.pages exceeds memory.maximum_pages".into())); }
    if m.runtime.features.windows(2).any(|w|w[0]>=w[1]) { return Err(InspectError::Invalid("runtime.features must be sorted and unique".into())); }
    if m.imports.windows(2).any(|w|w[0]>=w[1]) { return Err(InspectError::Invalid("imports must be sorted and unique".into())); }
    Ok(())
}
pub fn compare(snapshot:&Manifest,target:&Manifest)->Report {
    let mut f=Vec::new();
    macro_rules! finding { ($rule:expr,$sev:expr,$field:expr,$a:expr,$b:expr,$why:expr) => { f.push(Finding{rule:$rule.into(),severity:$sev.into(),field:$field.into(),snapshot:$a.to_string(),target:$b.to_string(),reason:$why.into()}) }; }
    if snapshot.module.sha256!=target.module.sha256 { finding!("MODULE_IDENTITY_MISMATCH","hard","module.sha256",snapshot.module.sha256,target.module.sha256,"snapshot state belongs to a different module"); }
    if snapshot.runtime.engine!=target.runtime.engine { finding!("ENGINE_MISMATCH","hard","runtime.engine",snapshot.runtime.engine,target.runtime.engine,"snapshot engine state is engine-specific"); }
    if snapshot.runtime.abi!=target.runtime.abi { finding!("RUNTIME_ABI_MISMATCH","hard","runtime.abi",snapshot.runtime.abi,target.runtime.abi,"runtime ABI differs"); }
    if snapshot.snapshot_version!=target.snapshot_version { finding!("SNAPSHOT_VERSION_MISMATCH","hard","snapshot_version",snapshot.snapshot_version,target.snapshot_version,"snapshot format versions differ"); }
    for x in &snapshot.runtime.features { if !target.runtime.features.contains(x) { finding!("REQUIRED_FEATURE_MISSING","hard",format!("runtime.features.{x}"),x,"<missing>","target runtime lacks a feature required by the snapshot"); } }
    for x in &target.runtime.features { if !snapshot.runtime.features.contains(x) { finding!("EXTRA_TARGET_FEATURE","drift",format!("runtime.features.{x}"),"<missing>",x,"additional target feature does not invalidate captured state"); } }
    if snapshot.runtime.engine_version!=target.runtime.engine_version { finding!("ENGINE_VERSION_DRIFT","drift","runtime.engine_version",snapshot.runtime.engine_version,target.runtime.engine_version,"engine version differs while engine identity and ABI match"); }
    if snapshot.module.name!=target.module.name { finding!("MODULE_NAME_DRIFT","drift","module.name",snapshot.module.name,target.module.name,"display name differs; content identity matches"); }
    if snapshot.imports!=target.imports { finding!("IMPORT_ABI_MISMATCH","hard","imports",format!("{} imports",snapshot.imports.len()),format!("{} imports",target.imports.len()),"import names, kinds, or ABI signatures differ"); }
    for (field,a,b) in [("memory.shared",snapshot.memory.shared,target.memory.shared),("memory.memory64",snapshot.memory.memory64,target.memory.memory64)] { if a!=b { finding!("MEMORY_LAYOUT_MISMATCH","hard",field,a,b,"memory addressing or sharing model differs"); } }
    if snapshot.memory.pages!=target.memory.pages { finding!("MEMORY_SIZE_DRIFT","drift","memory.pages",snapshot.memory.pages,target.memory.pages,"current memory size differs; restoration may require bounded growth or truncation"); }
    if target.memory.maximum_pages<snapshot.memory.pages { finding!("MEMORY_CAPACITY_INSUFFICIENT","hard","memory.maximum_pages",snapshot.memory.pages,target.memory.maximum_pages,"target maximum cannot contain snapshot memory"); }
    else if snapshot.memory.maximum_pages!=target.memory.maximum_pages { finding!("MEMORY_MAXIMUM_DRIFT","drift","memory.maximum_pages",snapshot.memory.maximum_pages,target.memory.maximum_pages,"declared maximum differs but target can contain captured memory"); }
    f.sort_by(|a,b|a.rule.cmp(&b.rule).then(a.field.cmp(&b.field)));
    let status=if f.iter().any(|x|x.severity=="hard"){Status::Incompatible}else if f.is_empty(){Status::Compatible}else{Status::CompatibleWithDrift};
    Report{schema_version:1,status,findings:f}
}

#[cfg(test)]
mod tests {
 use super::*;
 fn fixture()->Manifest { Manifest{schema_version:1,module:ModuleIdentity{sha256:"a".repeat(64),name:"m".into()},runtime:Runtime{engine:"engine".into(),engine_version:"1.0".into(),abi:"abi1".into(),features:vec!["bulk-memory".into()]},imports:vec![],memory:Memory{pages:2,maximum_pages:8,shared:false,memory64:false},snapshot_version:1} }
 #[test] fn categorizes_drift_and_hard_incompatibility(){let a=fixture();let mut b=a.clone();b.runtime.engine_version="2".into();b.memory.pages=3;assert_eq!(compare(&a,&b).status,Status::CompatibleWithDrift);b.runtime.abi="abi2".into();assert_eq!(compare(&a,&b).status,Status::Incompatible);}
}
