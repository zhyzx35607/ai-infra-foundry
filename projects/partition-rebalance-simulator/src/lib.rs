use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub partitions: Vec<String>,
    pub consumers: Vec<Consumer>,
    #[serde(default)]
    pub prior_ownership: BTreeMap<String, String>,
    #[serde(default)]
    pub events: Vec<MembershipEvent>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Consumer { pub id: String, #[serde(default)] pub subscriptions: Vec<String> }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MembershipEvent { pub action: EventAction, pub consumer: Consumer }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all="snake_case")]
pub enum EventAction { Join, Leave }
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum Strategy { Range, RoundRobin, Sticky }
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot { pub step: usize, pub event: String, pub ownership: BTreeMap<String,String>, pub moved: usize, pub gaps: Vec<String>, pub loads: BTreeMap<String,usize> }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub schema_version: u8, pub strategy: Strategy, pub snapshots: Vec<Snapshot>, pub total_movement: usize, pub convergence_steps: usize }
impl Workload {
 pub fn validate(&self)->Result<(),String>{
  if self.partitions.len()>100_000 || self.consumers.len()>10_000 {return Err("workload exceeds limits".into())}
  let ps:BTreeSet<_>=self.partitions.iter().collect(); if ps.len()!=self.partitions.len() || self.partitions.iter().any(String::is_empty){return Err("partitions must be unique and non-empty".into())}
  let mut ids=BTreeSet::new(); for c in &self.consumers {if c.id.is_empty()||!ids.insert(&c.id){return Err("consumer ids must be unique and non-empty".into())}}
  for (p,c) in &self.prior_ownership {if !ps.contains(p)||!ids.contains(c){return Err("prior ownership references unknown partition or consumer".into())}}
  for e in &self.events { match e.action {EventAction::Join=>{if e.consumer.id.is_empty(){return Err("consumer id cannot be empty".into())}},EventAction::Leave=>{}} }
  Ok(())
 }
}
fn eligible<'a>(p:&str, cs:&'a [Consumer])->Vec<&'a Consumer>{cs.iter().filter(|c|c.subscriptions.is_empty()||c.subscriptions.iter().any(|s|s=="*"||s==p)).collect()}
pub fn simulate(w:&Workload,strategy:Strategy)->Result<Report,String>{
 w.validate()?; let mut cs=w.consumers.clone(); let mut own=w.prior_ownership.clone(); let mut snapshots=Vec::new(); let mut total=0;
 let mut steps=Vec::new(); steps.push(("initial".to_string(),cs.clone(), own.clone()));
 for (i,e) in w.events.iter().enumerate(){match e.action {EventAction::Join=>{if cs.iter().any(|c|c.id==e.consumer.id){return Err("joining existing consumer".into())} cs.push(e.consumer.clone())},EventAction::Leave=>{if !cs.iter().any(|c|c.id==e.consumer.id){return Err("leaving unknown consumer".into())} cs.retain(|c|c.id!=e.consumer.id);own.retain(|_,v|v!=&e.consumer.id)}} steps.push((format!("event_{}",i+1),cs.clone(), own.clone()));}
 for (step,(label,members,previous)) in steps.iter().enumerate(){let next=assign(&w.partitions,members,previous,strategy); let moved=next.iter().filter(|(p,c)|previous.get(*p).is_some_and(|old|old!=*c)).count(); total+=moved; let gaps=w.partitions.iter().filter(|p|!next.contains_key(*p)).cloned().collect(); let mut loads=BTreeMap::new(); for c in members {loads.insert(c.id.clone(),0);} for c in next.values(){*loads.entry(c.clone()).or_insert(0)+=1;} snapshots.push(Snapshot{step,event:label.clone(),ownership:next.clone(),moved,gaps,loads}); }
 Ok(Report{schema_version:1,strategy,snapshots, total_movement:total,convergence_steps:steps.len()})
}
fn assign(parts:&[String],cs:&[Consumer],prior:&BTreeMap<String,String>,s:Strategy)->BTreeMap<String,String>{
 let mut out=BTreeMap::new(); let mut candidates:Vec<_>=parts.iter().filter(|p|!eligible(p,cs).is_empty()).collect();
 if s==Strategy::Sticky {for p in &candidates {if let Some(c)=prior.get(*p) {if eligible(p,cs).iter().any(|x|&x.id==c){out.insert((*p).clone(),c.clone());}}}}
 let mut counts:BTreeMap<String,usize>=cs.iter().map(|c|(c.id.clone(),out.values().filter(|x|*x==&c.id).count())).collect();
 candidates.sort(); for (idx,p) in candidates.iter().enumerate(){if out.contains_key(*p){continue} let elig=eligible(p,cs); let chosen=match s {Strategy::Range=>elig[idx.min(elig.len()-1)],Strategy::RoundRobin=>elig.iter().min_by_key(|c| counts[&c.id]).unwrap(),Strategy::Sticky=>elig.iter().min_by_key(|c|(counts[&c.id],c.id.as_str())).unwrap()}; out.insert((*p).clone(),chosen.id.clone());*counts.entry(chosen.id.clone()).or_default()+=1;}
 out
}
pub fn generated(partitions:usize,consumers:usize,seed:u64)->Workload{let ps=(0..partitions).map(|i|format!("p{i:04}")).collect::<Vec<_>>();let cs=(0..consumers).map(|i|Consumer{id:format!("c{i:03}"),subscriptions:vec![]}).collect::<Vec<_>>();let mut state=seed;let mut prior=BTreeMap::new();if consumers>0{for p in &ps{state=state.wrapping_mul(6364136223846793005).wrapping_add(1);prior.insert(p.clone(),format!("c{:03}",(state as usize)%consumers));}} Workload{partitions:ps,consumers:cs,prior_ownership:prior,events:vec![]}}
#[cfg(test)] mod tests{use super::*;#[test]fn strategies_obey_subscriptions_and_membership(){let mut w=generated(6,2,7);w.consumers[0].subscriptions=vec!["p000".into(),"p001".into()];w.events.push(MembershipEvent{action:EventAction::Join,consumer:Consumer{id:"c002".into(),subscriptions:vec![]}});for s in [Strategy::Range,Strategy::RoundRobin,Strategy::Sticky]{let r=simulate(&w,s).unwrap();let last=r.snapshots.last().unwrap();assert!(last.ownership.iter().all(|(p,c)|p!="p002"||c!="c000"));assert_eq!(last.gaps.len(),0);assert_eq!(r.convergence_steps,2);}}#[test]fn invalid_prior_rejected(){let mut w=generated(2,1,0);w.prior_ownership.insert("missing".into(),"c000".into());assert!(w.validate().is_err());}}
