use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError { Invalid(String), DuplicateId(String), Overflow }
impl fmt::Display for ScheduleError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { match self { Self::Invalid(s)=>write!(f,"invalid input: {s}"), Self::DuplicateId(s)=>write!(f,"duplicate request id: {s}"), Self::Overflow=>write!(f,"simulation time overflow") } } }
impl std::error::Error for ScheduleError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request { pub id:String, pub arrival_ms:u64, pub deadline_ms:u64, pub input_tokens:u32, pub output_tokens:u32, pub priority:u8, pub model:String, pub adapter:Option<String> }
impl Request { pub fn tokens(&self)->u64 { self.input_tokens as u64 + self.output_tokens as u64 } }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceProfile { pub max_batch_tokens:u64, pub max_sequences:usize, pub max_request_tokens:u32, pub prefill_tokens_per_ms:u64, pub decode_tokens_per_ms:u64, pub launch_overhead_ms:u64, pub kv_tokens:u64 }
impl ServiceProfile { pub fn validate(&self)->Result<(),ScheduleError>{ if self.max_batch_tokens==0||self.max_sequences==0||self.max_request_tokens<2||self.prefill_tokens_per_ms==0||self.decode_tokens_per_ms==0||self.kv_tokens==0 { return Err(ScheduleError::Invalid("capacities and token rates must be positive".into())); } Ok(()) } }
#[derive(Debug,Clone,Copy,Serialize,Deserialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub enum Policy { Fifo, ShortestRemainingWork, DeadlineAware }
#[derive(Debug,Clone,Serialize,Deserialize,PartialEq,Eq)]
pub struct RequestResult { pub id:String, pub admitted:bool, pub completion_ms:Option<u64>, pub queue_delay_ms:u64, pub deadline_missed:bool }
#[derive(Debug,Clone,Serialize,Deserialize,PartialEq,Eq)]
pub struct Metrics { pub seed:u64, pub policy:Policy, pub requests:u64, pub completed:u64, pub rejected:u64, pub throughput_per_second:u64, pub queue_delay_p50_ms:u64, pub queue_delay_p95_ms:u64, pub deadline_misses:u64, pub preemptions:u64, pub token_utilization_per_mille:u64, pub kv_utilization_per_mille:u64, pub results:Vec<RequestResult> }
#[derive(Clone)] struct State { request:Request, remaining:u32, ready:u64, started:bool }

pub fn simulate_requests(seed:u64, requests:&[Request], profile:&ServiceProfile, policy:Policy)->Result<Metrics,ScheduleError>{
 profile.validate()?; let mut ids=BTreeSet::new();
 for r in requests { if r.id.is_empty()||r.model.is_empty()||r.input_tokens==0||r.output_tokens==0||r.priority>9||r.deadline_ms<r.arrival_ms||r.tokens()>profile.max_request_tokens as u64||r.tokens()>profile.kv_tokens||r.tokens()>profile.max_batch_tokens { return Err(ScheduleError::Invalid(format!("request {} violates bounds",r.id))); } if !ids.insert(r.id.clone()){return Err(ScheduleError::DuplicateId(r.id.clone()));} }
 let mut order:Vec<usize>=(0..requests.len()).collect(); order.sort_by_key(|&i|(requests[i].arrival_ms,requests[i].id.clone()));
 let mut states:Vec<State>=requests.iter().cloned().map(|request|State{remaining:request.output_tokens,ready:request.arrival_ms,started:false,request}).collect();
 let mut pending:Vec<usize>=Vec::new();let mut running:Vec<usize>=Vec::new();let mut next=0;let mut now=0u64;let mut done=BTreeMap::<usize,u64>::new();let mut preemptions=0u64;let mut token_steps=0u64;let mut kv_steps=0u64;let mut busy_steps=0u64;
 while done.len()<requests.len(){
  while next<order.len()&&states[order[next]].request.arrival_ms<=now {pending.push(order[next]);states[order[next]].ready=now;next+=1;}
  if running.is_empty()&&pending.is_empty(){ if next==order.len(){break} now=now.max(states[order[next]].request.arrival_ms);continue; }
  let sort_key=|i:usize, ss:&[State]| match policy {Policy::Fifo=>(ss[i].request.arrival_ms,0u64,0u64,ss[i].request.id.clone()),Policy::ShortestRemainingWork=>(0,ss[i].remaining as u64,0,ss[i].request.id.clone()),Policy::DeadlineAware=>(ss[i].request.deadline_ms,0,std::cmp::Reverse(ss[i].request.priority).0 as u64,ss[i].request.id.clone())};
  pending.sort_by_key(|&i|sort_key(i,&states));
  // Admission uses current KV residency (prompt plus generated tokens). A newly arrived higher-ranked
  // request may evict the least urgent resident; its accumulated decode work is retained.
  loop { if pending.is_empty(){break} let i=pending[0]; let used:u64=running.iter().map(|&j|states[j].request.input_tokens as u64 + (states[j].request.output_tokens-states[j].remaining) as u64).sum(); let need=states[i].request.input_tokens as u64;
   if running.len()<profile.max_sequences&&used+need<=profile.kv_tokens {pending.remove(0);states[i].started=true;running.push(i);continue}
   if policy!=Policy::Fifo && !running.is_empty(){let worst=*running.iter().max_by_key(|&&j|sort_key(j,&states)).unwrap(); if sort_key(i,&states)<sort_key(worst,&states){running.retain(|&j|j!=worst);states[worst].ready=now;pending.push(worst);preemptions+=1;continue}}
   break;
  }
  if running.is_empty(){ // A request whose prompt fits alone is always admissible; progress to next arrival if blocked by ordering.
   if next<order.len(){now=now.max(states[order[next]].request.arrival_ms);continue}
   break
  }
  let active=running.clone(); let batch_tokens:u64=active.iter().map(|&i|states[i].request.input_tokens as u64+(states[i].request.output_tokens-states[i].remaining) as u64).sum();
  let decode=active.len() as u64; let duration=1; let until_arrival=if next<order.len(){states[order[next]].request.arrival_ms.saturating_sub(now)}else{u64::MAX}; let dt=duration.min(until_arrival.max(1));
  now=now.checked_add(dt).ok_or(ScheduleError::Overflow)?;busy_steps+=dt;token_steps=token_steps.saturating_add(decode.min(profile.decode_tokens_per_ms).saturating_mul(dt));kv_steps=kv_steps.saturating_add(batch_tokens.saturating_mul(dt));
  for i in active {let served=(profile.decode_tokens_per_ms.saturating_mul(dt)).max(1) as u32;states[i].remaining=states[i].remaining.saturating_sub(served);if states[i].remaining==0{done.insert(i,now);running.retain(|&j|j!=i);}}
 }
 let mut results=Vec::new();let mut delays=Vec::new();let mut misses=0u64;
 for (i,r) in states.iter().enumerate(){let completion=done.get(&i).copied();let admitted=completion.is_some();let delay=if admitted {r.ready.saturating_sub(r.request.arrival_ms)} else {0};if admitted{delays.push(delay)}let missed=completion.is_some_and(|t|t>r.request.deadline_ms);misses+=u64::from(missed);results.push(RequestResult{id:r.request.id.clone(),admitted,completion_ms:completion,queue_delay_ms:delay,deadline_missed:missed});}
 results.sort_by_key(|r|r.id.clone());delays.sort_unstable();let pct=|p:usize|if delays.is_empty(){0}else{delays[((delays.len()-1)*p).div_ceil(100)]};let completed=done.len() as u64;let span=done.values().copied().max().unwrap_or(1).max(1);
 Ok(Metrics{seed,policy,requests:requests.len() as u64,completed,rejected:requests.len() as u64-completed,throughput_per_second:completed.saturating_mul(1000)/span,queue_delay_p50_ms:pct(50),queue_delay_p95_ms:pct(95),deadline_misses:misses,preemptions,token_utilization_per_mille:token_steps.saturating_mul(1000).checked_div(profile.max_batch_tokens.saturating_mul(busy_steps).max(1)).unwrap_or(0).min(1000),kv_utilization_per_mille:kv_steps.saturating_mul(1000).checked_div(profile.kv_tokens.saturating_mul(busy_steps).max(1)).unwrap_or(0).min(1000),results})
}

pub fn generate(seed:u64,count:usize,p:&ServiceProfile)->Vec<Request>{let mut x=seed;let mut n=||{x=x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);x};(0..count).map(|i|{let v=n();let input=(1+v%64) as u32;let output=(1+(v>>8)%48) as u32;let arrival=(i as u64/4)*2+(v>>16)%3;Request{id:format!("r{i:06}"),arrival_ms:arrival,deadline_ms:arrival+20+(v>>32)%250,input_tokens:input.min(p.max_request_tokens-1),output_tokens:output.min(p.max_request_tokens-input.min(p.max_request_tokens-1)),priority:((v>>24)%10) as u8,model:"default".into(),adapter:None}}).collect()}
pub fn simulate(seed:u64,count:usize,p:&ServiceProfile,policy:Policy)->Result<Metrics,ScheduleError>{let r=generate(seed,count,p);simulate_requests(seed,&r,p,policy)}
