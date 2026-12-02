use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package { pub id: String, pub name: String, #[serde(default)] pub targets: Vec<Target>, #[serde(default)] pub features: BTreeMap<String, Vec<String>>, #[serde(default)] pub dependencies: Vec<Dependency> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target { pub name: String, #[serde(default)] pub kind: Vec<String>, #[serde(default)] pub src_path: String }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dependency { pub name: String, pub package: Option<String>, #[serde(default)] pub optional: bool, #[serde(default)] pub kind: Option<String>, #[serde(default)] pub uses_default_features: bool, #[serde(default)] pub features: Vec<String> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Graph { pub packages: Vec<Package>, pub compiler_version: String }
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeSet { #[serde(default)] pub sources: BTreeSet<String>, #[serde(default)] pub manifests: BTreeSet<String>, #[serde(default)] pub features: BTreeMap<String, BTreeSet<String>>, pub compiler_version: Option<String> }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause { pub input: String, pub chain: Vec<String> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetPlan { pub package: String, pub target: String, pub causes: Vec<Cause>, pub estimated_work: u64 }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report { pub conservative: Vec<TargetPlan>, pub fingerprint_aware: Vec<TargetPlan>, pub work_saved: u64, pub cycles: Vec<Vec<String>> }

impl Graph {
    pub fn from_metadata(json: &str, max_bytes: usize) -> Result<Self, String> {
        if json.len() > max_bytes { return Err(format!("metadata exceeds {max_bytes} byte limit")); }
        let m: Metadata = serde_json::from_str(json).map_err(|e| format!("invalid Cargo metadata: {e}"))?;
        if m.packages.len() > 10_000 { return Err("metadata package limit exceeded".into()); }
        let nodes: BTreeMap<_, _> = m.resolve.map(|r| r.nodes.into_iter().map(|n| (n.id.clone(), n)).collect()).unwrap_or_default();
        let mut packages = Vec::new();
        for p in m.packages {
            let node = nodes.get(&p.id);
            let mut deps: Vec<Dependency> = p.dependencies.into_iter().map(|d| Dependency { name:d.name, package:d.package, optional:d.optional, kind:d.kind, uses_default_features:d.uses_default_features, features:d.features }).collect();
            if let Some(node)=node { for dep in &node.deps { if !deps.iter().any(|d|d.package.as_deref()==Some(dep.pkg.as_str())) { deps.push(Dependency {name:dep.name.clone(),package:Some(dep.pkg.clone()),optional:false,kind:None,uses_default_features:true,features:Vec::new()}); } } }
            let features = node.map(|n| n.features.iter().map(|f| (f.feature.clone(), f.values.clone())).collect()).unwrap_or_default();
            let targets = p.targets.into_iter().map(|t| Target { name:t.name, kind:t.kind, src_path:t.src_path }).collect();
            packages.push(Package { id:p.id, name:p.name, targets, features, dependencies:deps });
        }
        packages.sort_by(|a,b| a.id.cmp(&b.id));
        Ok(Self { packages, compiler_version:m.rustc_version })
    }
    pub fn load(path: &Path, max_bytes: usize) -> Result<Self,String> { let meta=fs::metadata(path).map_err(|e|e.to_string())?; if meta.len() as usize > max_bytes { return Err(format!("metadata exceeds {max_bytes} byte limit")); } Self::from_metadata(&fs::read_to_string(path).map_err(|e|e.to_string())?,max_bytes) }
    pub fn plan(&self, changes: &ChangeSet) -> Report {
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for p in &self.packages { for d in &p.dependencies { if let Some(id)=d.package.as_ref().filter(|id| self.packages.iter().any(|x| &x.id==*id)) { adj.entry(id.clone()).or_default().insert(p.id.clone()); } } }
        let cycles = find_cycles(&adj);
        let mut seeds: BTreeMap<String, Vec<(String, Vec<String>)>>=BTreeMap::new();
        for p in &self.packages {
            if changes.sources.iter().any(|s| s==&p.id || p.targets.iter().any(|t|t.src_path==*s)) { seeds.entry(p.id.clone()).or_default().push(("source".into(),vec![p.name.clone(),"source edit".into()])); }
            if changes.manifests.contains(&p.id) { seeds.entry(p.id.clone()).or_default().push(("manifest".into(),vec![p.name.clone(),"manifest edit".into()])); }
            if let Some(fs)=changes.features.get(&p.id) { for f in fs { seeds.entry(p.id.clone()).or_default().push((format!("feature:{f}"),vec![p.name.clone(),format!("feature {f}")])); } }
        }
        if changes.compiler_version.as_ref().is_some_and(|v|v!=&self.compiler_version) { for p in &self.packages { seeds.entry(p.id.clone()).or_default().push(("compiler_version".into(),vec!["compiler version changed".into(),p.name.clone()])); } }
        let affected = propagate(&adj,&seeds);
        let conservative = self.targets(&affected,false);
        let fingerprint_aware = self.targets(&affected,true);
        let a:u64=conservative.iter().map(|x|x.estimated_work).sum(); let b:u64=fingerprint_aware.iter().map(|x|x.estimated_work).sum();
        Report { conservative,fingerprint_aware,work_saved:a.saturating_sub(b),cycles }
    }
    fn targets(&self, affected:&BTreeMap<String,Vec<Cause>>, fingerprint:bool)->Vec<TargetPlan> {
        let mut out=Vec::new(); for p in &self.packages { if let Some(causes)=affected.get(&p.id) { for t in &p.targets { let direct=causes.iter().any(|c| c.chain.first()==Some(&p.name)); let config=causes.iter().any(|c| c.input!="source"); let rebuild=!fingerprint || direct || config; if rebuild { out.push(TargetPlan { package:p.name.clone(),target:t.name.clone(),causes:causes.clone(),estimated_work:if fingerprint {50} else {100} }); } } } } out }
}

fn propagate(adj:&BTreeMap<String,BTreeSet<String>>, seeds:&BTreeMap<String,Vec<(String,Vec<String>)>>)->BTreeMap<String,Vec<Cause>> {
    let mut result:BTreeMap<String,Vec<Cause>>=BTreeMap::new(); let mut q=VecDeque::new();
    for (id,items) in seeds { for (input,chain) in items { let c=Cause{input:input.clone(),chain:chain.clone()}; result.entry(id.clone()).or_default().push(c.clone()); q.push_back((id.clone(),c)); } }
    while let Some((id,cause))=q.pop_front() { if let Some(next)=adj.get(&id) { for n in next { let mut c=cause.clone(); c.chain.push(n.clone()); let list=result.entry(n.clone()).or_default(); if !list.contains(&c) { list.push(c.clone()); q.push_back((n.clone(),c)); } } } }
    for causes in result.values_mut() { causes.sort_by(|a,b|(&a.input,&a.chain).cmp(&(&b.input,&b.chain))); } result
}
fn find_cycles(adj:&BTreeMap<String,BTreeSet<String>>)->Vec<Vec<String>> {
    fn visit(n:&str, adj:&BTreeMap<String,BTreeSet<String>>, stack:&mut Vec<String>, done:&mut BTreeSet<String>, found:&mut BTreeSet<Vec<String>>) {
        if let Some(i)=stack.iter().position(|x|x==n) { let mut c=stack[i..].to_vec(); c.push(n.into()); found.insert(c); return; }
        if done.contains(n) { return; }
        stack.push(n.into()); if let Some(ns)=adj.get(n) { for x in ns { visit(x,adj,stack,done,found); } } stack.pop(); done.insert(n.into());
    }
    let mut done=BTreeSet::new(); let mut found=BTreeSet::new(); for n in adj.keys() { visit(n,adj,&mut Vec::new(),&mut done,&mut found); } found.into_iter().collect()
}

#[derive(Deserialize)] struct Metadata { #[serde(default)] packages:Vec<MetaPackage>, #[serde(default)] resolve:Option<MetaResolve>, #[serde(default)] rustc_version:String }
#[derive(Deserialize)] struct MetaPackage { id:String,name:String,#[serde(default)] targets:Vec<MetaTarget>,#[serde(default)] dependencies:Vec<MetaDependency> }
#[derive(Deserialize)] struct MetaTarget { name:String,#[serde(default)] kind:Vec<String>,#[serde(default)] src_path:String }
#[derive(Deserialize)] struct MetaDependency { name:String,#[serde(default)] package:Option<String>,#[serde(default)] optional:bool,#[serde(default)] kind:Option<String>,#[serde(default)] uses_default_features:bool,#[serde(default)] features:Vec<String> }
#[derive(Deserialize)] struct MetaResolve { #[serde(default)] nodes:Vec<MetaNode> }
#[derive(Deserialize)] struct MetaNode { id:String,#[serde(default)] features:Vec<MetaFeature>,#[serde(default)] deps:Vec<MetaResolvedDep> }
#[derive(Deserialize)] struct MetaResolvedDep { name:String,pkg:String }
#[derive(Deserialize)] struct MetaFeature { feature:String,#[serde(default)] values:Vec<String> }

