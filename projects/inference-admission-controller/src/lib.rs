use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::{Arc, Mutex}};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request { pub id: String, pub tenant: String, pub prompt_tokens: u64, pub max_generation_tokens: u64, #[serde(default)] pub priority: i32 }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantBudget { pub token_limit: u64, pub max_context_tokens: u64 }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capacity { pub total_tokens: u64, pub estimated_tokens_per_second: u64 }
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum QueuePolicy { Queue, Reject }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case", tag="decision", content="detail")]
pub enum Admission { Admitted { reservation_id: u64 }, Queued { estimated_wait_seconds: u64 }, Rejected { reason: String } }
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum State { Active, Completed, Cancelled }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Utilization { pub reserved_tokens: u64, pub peak_reserved_tokens: u64, pub active_reservations: usize, pub queued_requests: usize }
#[derive(Clone, Debug)]
struct Reservation { tenant: String, amount: u64, generation: u64, state: State }
#[derive(Default)]
struct Ledger { next_id: u64, reservations: BTreeMap<u64, Reservation>, tenant_reserved: BTreeMap<String,u64>, queued: Vec<Request>, reserved: u64, peak: u64 }
#[derive(Clone)]
pub struct Controller { inner: Arc<Mutex<Ledger>>, budgets: BTreeMap<String,TenantBudget>, capacity: Capacity, policy: QueuePolicy }
impl Controller {
 pub fn new(budgets:BTreeMap<String,TenantBudget>,capacity:Capacity,policy:QueuePolicy)->Self { Self{inner:Arc::new(Mutex::new(Ledger{next_id:1,..Ledger::default()})),budgets,capacity,policy} }
 pub fn admit(&self,r:Request)->Admission {
  let Some(b)=self.budgets.get(&r.tenant) else{return Admission::Rejected{reason:"unknown_tenant".into()}};
  let Some(total)=r.prompt_tokens.checked_add(r.max_generation_tokens) else{return Admission::Rejected{reason:"token_count_overflow".into()}};
  if total>b.max_context_tokens{return Admission::Rejected{reason:"context_limit".into()}}
  if total>b.token_limit{return Admission::Rejected{reason:"tenant_budget".into()}}
  let mut l=self.inner.lock().expect("ledger poisoned");
  let used=l.tenant_reserved.get(&r.tenant).copied().unwrap_or(0);
  if used.checked_add(total).map_or(true,|n|n>b.token_limit) {return self.wait_or_reject(&mut l,r,total)}
  if l.reserved.checked_add(total).map_or(true,|n|n>self.capacity.total_tokens) {return self.wait_or_reject(&mut l,r,total)}
  let id=l.next_id; l.next_id=l.next_id.checked_add(1).expect("reservation id exhausted");
  l.reserved+=total; l.peak=l.peak.max(l.reserved); *l.tenant_reserved.entry(r.tenant.clone()).or_default()+=total;
  l.reservations.insert(id,Reservation{tenant:r.tenant,amount:total,generation:r.max_generation_tokens,state:State::Active}); Admission::Admitted{reservation_id:id}
 }
 fn wait_or_reject(&self,l:&mut Ledger,r:Request,total:u64)->Admission { match self.policy {QueuePolicy::Reject=>Admission::Rejected{reason:"capacity_unavailable".into()},QueuePolicy::Queue=>{let rate=self.capacity.estimated_tokens_per_second.max(1);let wait=l.reserved.saturating_add(total).saturating_sub(self.capacity.total_tokens).div_ceil(rate); l.queued.push(r);Admission::Queued{estimated_wait_seconds:wait}}} }
 pub fn complete(&self,id:u64,generated:u64)->bool {let mut l=self.inner.lock().expect("ledger poisoned"); let Some(x)=l.reservations.get_mut(&id) else{return false}; if x.state!=State::Active{return false} let actual=x.amount-x.generation+generated.min(x.generation); let release=x.amount-actual; x.amount=actual;x.state=State::Completed; l.reserved-=release; let tenant=x.tenant.clone(); if let Some(v)=l.tenant_reserved.get_mut(&tenant){*v-=release} true }
 pub fn cancel(&self,id:u64)->bool {let mut l=self.inner.lock().expect("ledger poisoned"); let Some(x)=l.reservations.get_mut(&id) else{return false}; if x.state!=State::Active{return false} x.state=State::Cancelled; let amt=x.amount; let tenant=x.tenant.clone(); l.reserved-=amt; if let Some(v)=l.tenant_reserved.get_mut(&tenant){*v-=amt} true }
 pub fn state(&self,id:u64)->Option<State>{self.inner.lock().ok()?.reservations.get(&id).map(|r|r.state)}
 pub fn utilization(&self)->Utilization{let l=self.inner.lock().expect("ledger poisoned");Utilization{reserved_tokens:l.reserved,peak_reserved_tokens:l.peak,active_reservations:l.reservations.values().filter(|r|r.state==State::Active).count(),queued_requests:l.queued.len()}}
 pub fn queued(&self)->Vec<Request>{self.inner.lock().expect("ledger poisoned").queued.clone()}
}

#[cfg(test)] mod tests {
 use super::*; use std::thread;
 fn controller()->Controller {Controller::new(BTreeMap::from([("t".into(),TenantBudget{token_limit:100,max_context_tokens:80})]),Capacity{total_tokens:100,estimated_tokens_per_second:10},QueuePolicy::Queue)}
 fn req(id:&str,n:u64)->Request{Request{id:id.into(),tenant:"t".into(),prompt_tokens:n,max_generation_tokens:20,priority:0}}
 #[test] fn lifecycle_and_limits(){let c=controller();let id=match c.admit(req("a",30)){Admission::Admitted{reservation_id}=>reservation_id,_=>panic!()};assert_eq!(c.utilization().reserved_tokens,50);assert!(c.complete(id,5));assert!(!c.complete(id,5));assert_eq!(c.utilization().reserved_tokens,35);assert_eq!(c.admit(req("big",70)),Admission::Rejected{reason:"context_limit".into()});}
 #[test] fn concurrent_admission_never_oversubscribes(){let c=controller();let mut ts=vec![];for i in 0..20{let x=c.clone();ts.push(thread::spawn(move||x.admit(req(&i.to_string(),10))))}for t in ts{let _=t.join().unwrap();}assert!(c.utilization().reserved_tokens<=100);assert_eq!(c.utilization().reserved_tokens,100);}
 #[test] fn cancellation_is_idempotent(){let c=controller();let id=match c.admit(req("a",10)){Admission::Admitted{reservation_id}=>reservation_id,_=>panic!()};assert!(c.cancel(id));assert!(!c.cancel(id));assert_eq!(c.utilization().reserved_tokens,0);}
}
