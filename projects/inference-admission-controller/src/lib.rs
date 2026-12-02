use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub tenant: String,
    pub at: u64,
    #[serde(default)]
    pub deadline: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    pub service_seconds: u64,
    #[serde(default)]
    pub priority: bool,
}
impl Request {
    fn cost(&self) -> Option<u64> { self.prompt_tokens.checked_add(self.generation_tokens) }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TenantLimit { pub budget: u64, #[serde(default)] pub reserved: u64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub capacity: usize,
    #[serde(default)] pub queue_capacity: usize,
    #[serde(default)] pub reserved_capacity: usize,
    pub tenants: BTreeMap<String, TenantLimit>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Decision {
    pub id: String, pub tenant: String, pub at: u64, pub status: String,
    pub reason: String, pub cost: u64,
    #[serde(skip_serializing_if="Option::is_none")] pub start: Option<u64>,
    #[serde(skip_serializing_if="Option::is_none")] pub finish: Option<u64>,
    #[serde(skip_serializing_if="Option::is_none")] pub reservation: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Summary { pub queue_peak: usize, pub in_flight: usize, pub used_by_tenant: BTreeMap<String,u64>, pub budget_by_tenant: BTreeMap<String,u64> }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub decisions: Vec<Decision>, pub summary: Summary, pub accepted: usize, pub deferred: usize, pub rejected: usize, pub deadline_outcomes: usize, pub budget_utilization: BTreeMap<String,f64> }
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum TraceRow { Config { config: Config }, Request { request: Request } }
#[derive(Clone, Debug, Deserialize)]
pub struct Workload { pub config: Config, pub requests: Vec<Request> }
#[derive(Clone, Debug)]
struct Job { finish: u64, tenant: String, cost: u64 }

pub fn replay(config: &Config, requests: &[Request]) -> Result<Report, String> {
    if config.capacity == 0 || config.reserved_capacity > config.capacity || config.tenants.is_empty() || config.tenants.iter().any(|(n,l)| n.is_empty() || l.reserved > l.budget) { return Err("invalid configuration".into()); }
    let mut ordered: Vec<(usize,&Request)> = requests.iter().enumerate().collect();
    let mut seen = BTreeSet::new();
    for (i,r) in &ordered {
        if r.id.is_empty() || !seen.insert(r.id.as_str()) || r.at > i64::MAX as u64 || r.deadline > i64::MAX as u64 || r.service_seconds == 0 || r.cost().unwrap_or(0)==0 || !config.tenants.contains_key(&r.tenant) { return Err(format!("invalid request at index {i}")); }
    }
    ordered.sort_by_key(|(i,r)| (r.at,*i));
    let last_at=ordered.iter().map(|(_,r)|r.at).max().unwrap_or(0);
    let mut jobs: Vec<Job>=Vec::new(); let mut used=BTreeMap::<String,u64>::new(); let mut decisions=Vec::new(); let mut queue_peak=0;
    for (_,r) in ordered {
        jobs.retain(|j| { if j.finish<=r.at { let v=used.get_mut(&j.tenant).expect("tenant usage"); *v-=j.cost; false } else { true } });
        let limit=&config.tenants[&r.tenant];
        let slots=if r.priority {config.capacity} else {config.capacity.saturating_sub(config.reserved_capacity).max(1)};
        let start=if jobs.len()<slots {r.at} else {jobs.iter().map(|j|j.finish).min().unwrap_or(r.at)};
        let queued=start>r.at; if queued {queue_peak=queue_peak.max(jobs.len().saturating_sub(slots)+1);}
        let cost=r.cost().ok_or_else(||"token count overflow".to_string())?;
        let finish=start.checked_add(r.service_seconds).ok_or_else(||"time overflow".to_string())?;
        let (status,reason,accepted)=if queued && jobs.len().saturating_sub(slots)>=config.queue_capacity {("reject","queue_full",false)} else if r.deadline>0 && finish>r.deadline {("defer","deadline",false)} else if cost>limit.budget.saturating_sub(*used.get(&r.tenant).unwrap_or(&0)) {("reject","tenant_budget",false)} else {("accept",if queued{"queued_for_capacity"}else if jobs.len()>=config.capacity-config.reserved_capacity {"reserved_capacity_borrowed"}else{"capacity_available"},true)};
        if accepted { *used.entry(r.tenant.clone()).or_default()+=cost; jobs.push(Job{finish,tenant:r.tenant.clone(),cost}); }
        decisions.push(Decision{id:r.id.clone(),tenant:r.tenant.clone(),at:r.at,status:status.into(),reason:reason.into(),cost,start:if accepted||reason=="deadline"{Some(start)}else{None},finish:if accepted||reason=="deadline"{Some(finish)}else{None},reservation:accepted.then(||r.id.clone())});
    }
    jobs.retain(|j| {if j.finish<=last_at {let v=used.get_mut(&j.tenant).expect("tenant usage");*v-=j.cost;false}else{true}});
    let budget_by_tenant=config.tenants.iter().map(|(k,v)|(k.clone(),v.budget)).collect::<BTreeMap<_,_>>();
    let budget_utilization=budget_by_tenant.iter().map(|(k,b)|(k.clone(),if *b==0 {0.0}else{*used.get(k).unwrap_or(&0) as f64 / *b as f64})).collect();
    let accepted=decisions.iter().filter(|d|d.status=="accept").count(); let deferred=decisions.iter().filter(|d|d.status=="defer").count(); let rejected=decisions.iter().filter(|d|d.status=="reject").count(); let deadline_outcomes=decisions.iter().filter(|d|d.reason=="deadline").count();
    Ok(Report{decisions,summary:Summary{queue_peak,in_flight:jobs.len(),used_by_tenant:used,budget_by_tenant},accepted,deferred,rejected,deadline_outcomes,budget_utilization})
}

#[cfg(test)] mod tests {
    use super::*;
    fn config()->Config { Config{capacity:1,queue_capacity:1,reserved_capacity:0,tenants:BTreeMap::from([("a".into(),TenantLimit{budget:10,reserved:0})])} }
    fn req(id:&str,at:u64,deadline:u64,cost:u64)->Request {Request{id:id.into(),tenant:"a".into(),at,deadline,prompt_tokens:cost,generation_tokens:0,service_seconds:5,priority:false}}
    #[test] fn queue_deadline_and_budget_are_reported() {let r=replay(&config(),&[req("first",0,0,4),req("late",0,2,1),req("budget",1,0,7)]).unwrap();assert_eq!((r.accepted,r.deferred,r.rejected),(1,1,1));assert_eq!(r.decisions[1].reason,"deadline");assert_eq!(r.decisions[2].reason,"tenant_budget");}
    #[test] fn orders_arrivals_stably_and_rejects_bad_input() {let mut later=req("later",4,0,1);later.service_seconds=1;let r=replay(&config(),&[later,req("earlier",0,0,1)]).unwrap();assert_eq!(r.decisions[0].id,"earlier");assert!(replay(&config(),&[req("bad",0,0,0)]).is_err());}
}
