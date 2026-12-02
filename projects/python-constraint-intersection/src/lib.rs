use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

const MAX_VERSION_PARTS: usize = 8;
const MAX_COMPONENT: u64 = 1_000_000_000;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub python_version: String,
    pub python_full_version: String,
    pub implementation_name: String,
    pub sys_platform: String,
    pub platform_system: String,
    pub platform_machine: String,
    pub os_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Requirement {
    pub name: String,
    #[serde(default)]
    pub specifier: String,
    #[serde(default)]
    pub marker: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PackageResult {
    pub feasible: bool,
    pub candidates: Vec<String>,
    pub conflicting_requirements: Vec<Requirement>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub feasible: bool,
    pub packages: BTreeMap<String, PackageResult>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Version(pub Vec<u64>);

impl Version {
    pub fn parse(input: &str) -> Result<Self, String> {
        if input.is_empty() { return Err("empty version".into()); }
        let components: Vec<&str> = input.split('.').collect();
        if components.len() > MAX_VERSION_PARTS { return Err("too many version components".into()); }
        let mut values = Vec::with_capacity(components.len());
        for part in components {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) { return Err(format!("invalid version component {part:?}")); }
            let value = part.parse::<u64>().map_err(|_| "version component overflow".to_string())?;
            if value > MAX_COMPONENT { return Err("version component exceeds parser bound".into()); }
            values.push(value);
        }
        while values.last() == Some(&0) && values.len() > 1 { values.pop(); }
        Ok(Self(values))
    }
    fn padded(&self, n: usize) -> Vec<u64> { let mut v=self.0.clone(); v.resize(n,0); v }
}
impl Ord for Version { fn cmp(&self, other:&Self)->Ordering { let n=self.0.len().max(other.0.len()); self.padded(n).cmp(&other.padded(n)) } }
impl PartialOrd for Version { fn partial_cmp(&self, other:&Self)->Option<Ordering>{Some(self.cmp(other))} }
impl fmt::Display for Version { fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result { write!(f,"{}",self.0.iter().map(u64::to_string).collect::<Vec<_>>().join(".")) } }

#[derive(Clone, Debug)]
enum Op { Eq, Ne, Lt, Le, Gt, Ge, Compatible, WildEq, WildNe }
#[derive(Clone, Debug)]
struct Clause { op: Op, version: Version, prefix_len: usize }

pub fn parse_specifier(input: &str) -> Result<Vec<String>, String> {
    let mut out=Vec::new();
    for raw in input.split(',') {
        let text=raw.trim(); if text.is_empty() { return Err("empty specifier clause".into()); }
        let (op, value)=if let Some(v)=text.strip_prefix("~="){(Op::Compatible,v)} else if let Some(v)=text.strip_prefix("=="){(Op::Eq,v)} else if let Some(v)=text.strip_prefix("!="){(Op::Ne,v)} else if let Some(v)=text.strip_prefix("<="){(Op::Le,v)} else if let Some(v)=text.strip_prefix(">="){(Op::Ge,v)} else if let Some(v)=text.strip_prefix('<'){(Op::Lt,v)} else if let Some(v)=text.strip_prefix('>'){(Op::Gt,v)} else {return Err(format!("unsupported specifier {text:?}"));};
        let wildcard=value.ends_with(".*");
        let number=if wildcard { value.strip_suffix(".*").unwrap_or(value) } else { value };
        if wildcard && !matches!(op,Op::Eq|Op::Ne) {return Err("wildcards are supported only with == and !=".into());}
        let version=Version::parse(number)?;
        if matches!(op,Op::Compatible) && version.0.len()<2 {return Err("compatible release requires at least two components".into());}
        let normalized=if wildcard { format!("{}{}.*", if matches!(op,Op::Eq){"=="}else{"!="},version) } else { format!("{}{}",match op {Op::Eq=>"==",Op::Ne=>"!=",Op::Lt=>"<",Op::Le=>"<=",Op::Gt=>">",Op::Ge=>">=",Op::Compatible=>"~=" ,_=>""},version) };
        out.push(normalized);
    }
    Ok(out)
}

fn clauses(input:&str)->Result<Vec<Clause>,String>{
    parse_specifier(input)?.into_iter().map(|s|{
        let (op,rest)=if let Some(v)=s.strip_prefix("~="){(Op::Compatible,v)}else if let Some(v)=s.strip_prefix("=="){(Op::Eq,v)}else if let Some(v)=s.strip_prefix("!="){(Op::Ne,v)}else if let Some(v)=s.strip_prefix("<="){(Op::Le,v)}else if let Some(v)=s.strip_prefix(">="){(Op::Ge,v)}else if let Some(v)=s.strip_prefix('<'){(Op::Lt,v)}else if let Some(v)=s.strip_prefix('>'){(Op::Gt,v)}else{return Err("invalid normalized clause".into())};
        let wild=rest.ends_with(".*"); let raw=rest.strip_suffix(".*").unwrap_or(rest); let version=Version::parse(raw)?;
        Ok(Clause{op:if wild {if matches!(op,Op::Eq){Op::WildEq}else{Op::WildNe}}else{op},prefix_len:version.0.len(),version})
    }).collect()
}

fn matches_clause(v:&Version,c:&Clause)->bool{
    let order=v.cmp(&c.version);
    match c.op {
        Op::Eq=>order==Ordering::Equal, Op::Ne=>order!=Ordering::Equal, Op::Lt=>order==Ordering::Less, Op::Le=>order!=Ordering::Greater,
        Op::Gt=>order==Ordering::Greater, Op::Ge=>order!=Ordering::Less,
        Op::WildEq|Op::WildNe=>{let equal=v.0.len()>c.prefix_len && v.0.iter().take(c.prefix_len).eq(c.version.0.iter()); if matches!(c.op,Op::WildEq){equal}else{!equal}},
        Op::Compatible=>{let upper_index=c.version.0.len()-1; let mut upper=c.version.0[..upper_index].to_vec(); upper[upper_index-1]+=1; let upper=Version(upper); v>=&c.version && v<&upper}
    }
}
fn satisfies(spec:&str,v:&Version)->bool{clauses(spec).map(|cs|cs.iter().all(|c|matches_clause(v,c))).unwrap_or(false)}

fn marker_active(marker:Option<&str>,env:&Environment)->Result<bool,String>{
    let Some(marker)=marker else{return Ok(true)};
    // Bounded, deterministic marker subset: conjunctions of quoted equality/inequality comparisons.
    for term in marker.split(" and ") {
        let (key,op,val)=if let Some((a,b))=term.split_once("=="){(a.trim(),"==",b.trim())}else if let Some((a,b))=term.split_once("!="){(a.trim(),"!=",b.trim())}else{return Err(format!("unsupported marker expression {term:?}"));};
        let value=val.trim_matches(['\'', '"']);
        let actual=match key {"python_version"=>&env.python_version,"python_full_version"=>&env.python_full_version,"implementation_name"=>&env.implementation_name,"sys_platform"=>&env.sys_platform,"platform_system"=>&env.platform_system,"platform_machine"=>&env.platform_machine,"os_name"=>&env.os_name,_=>return Err(format!("unsupported marker variable {key:?}"))};
        if (op=="==") != (actual==value) {return Ok(false);}
    }
    Ok(true)
}

fn feasible(reqs:&[Requirement])->bool{
    if reqs.is_empty(){return true;}
    let candidates=candidate_versions(reqs);
    candidates.iter().any(|v|reqs.iter().all(|r|satisfies(&r.specifier,v)))
}

fn candidate_versions(reqs:&[Requirement])->Vec<Version>{
    let mut candidates=vec![Version(vec![0])];
    for r in reqs { if let Ok(cs)=clauses(&r.specifier) { for c in cs {
        candidates.push(c.version.clone());
        for position in 0..c.version.0.len() {
            let mut adjacent=c.version.0.clone();
            adjacent[position]=adjacent[position].saturating_add(1);
            adjacent.truncate(position+1);
            candidates.push(Version(adjacent));
        }
        if matches!(c.op,Op::Compatible) {
            let mut upper=c.version.0[..c.version.0.len()-1].to_vec();
            if let Some(last)=upper.last_mut(){*last=last.saturating_add(1);}
            candidates.push(Version(upper));
        }
    } } }
    candidates.sort();
    candidates.dedup();
    candidates
}

pub fn resolve(requirements:&[Requirement],environment:&Environment)->Report{
    let mut grouped:BTreeMap<String,Vec<Requirement>>=BTreeMap::new(); let mut diagnostics=Vec::new();
    for r in requirements { match marker_active(r.marker.as_deref(),environment) {Ok(true)=>grouped.entry(r.name.to_ascii_lowercase()).or_default().push(r.clone()),Ok(false)=>{},Err(e)=>diagnostics.push(format!("{}: {e}",r.name))} }
    let mut packages=BTreeMap::new();
    for (name,reqs) in grouped {
        let mut active=Vec::new();
        for r in &reqs { if let Err(e)=parse_specifier(&r.specifier){diagnostics.push(format!("{}: {e}",r.name));} else {active.push(r.clone());} }
        let ok=feasible(&active); let mut core=Vec::new();
        if !ok { core=active.clone(); let mut i=0; while i<core.len(){let mut trial=core.clone();trial.remove(i);if !feasible(&trial){core=trial;}else{i+=1;}} }
        let candidates=if ok {candidate_versions(&active).into_iter().filter(|v|active.iter().all(|r|satisfies(&r.specifier,v))).take(8).map(|v|v.to_string()).collect()} else {Vec::new()};
        packages.insert(name,PackageResult{feasible:ok,candidates,conflicting_requirements:core});
    }
    let all=packages.values().all(|p|p.feasible)&&diagnostics.is_empty(); Report{feasible:all,packages,diagnostics}
}
