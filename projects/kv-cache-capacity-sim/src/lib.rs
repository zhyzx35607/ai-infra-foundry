use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, fmt};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Device { pub capacity_bytes: u64, pub reserved_bytes: u64 }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Layer { pub count: u64 }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Head { pub kv_heads: u64, pub dimension: u64, pub bytes_per_element: u64 }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Block { pub tokens: u64 }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request { pub id: String, pub arrival: u64, pub prompt_tokens: u64, pub generation_tokens: u64, pub tokens_per_tick: u64, pub lifetime: u64 }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all="snake_case")]
pub enum FreePolicy { FirstFit, SmallestFit }
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all="snake_case")]
pub enum EvictionPolicy { Reject, Oldest }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config { pub device: Device, pub layers: Layer, pub head: Head, pub block: Block, pub free_policy: FreePolicy, pub eviction: EvictionPolicy }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload { pub config: Config, pub requests: Vec<Request> }
#[derive(Clone, Debug, Serialize)]
pub struct Outcome { pub id: String, pub admitted: bool, pub reason: Option<String>, pub allocated_bytes: u64 }
#[derive(Clone, Debug, Serialize)]
pub struct Metrics { pub peak_allocated_bytes: u64, pub allocated_bytes: u64, pub utilization: f64, pub evictions: u64, pub fragmentation_bytes: u64, pub outcomes: Vec<Outcome>, pub trace: Vec<String> }
#[derive(Debug)] pub enum SimError { Invalid(&'static str), Overflow }
impl fmt::Display for SimError { fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result { match self { Self::Invalid(s)=>write!(f,"invalid configuration: {s}"), Self::Overflow=>f.write_str("memory arithmetic overflow") } } }
impl std::error::Error for SimError {}
fn mul(a:u64,b:u64)->Result<u64,SimError>{a.checked_mul(b).ok_or(SimError::Overflow)}
fn add(a:u64,b:u64)->Result<u64,SimError>{a.checked_add(b).ok_or(SimError::Overflow)}
impl Config {
 /// Computes KV bytes held by a token across layers, heads, and K/V tensors.
 ///
 /// # Errors
 /// Returns `SimError::Overflow` when model dimensions overflow `u64` byte arithmetic.
 pub fn bytes_per_token(&self)->Result<u64,SimError>{ mul(mul(mul(self.layers.count, self.head.kv_heads)?,self.head.dimension)?,mul(self.head.bytes_per_element,2)?) }
}
#[derive(Clone)] struct Active { id:String, blocks:Vec<u64>, since:u64, end:u64 }
/// Replays requests in arrival order and returns a deterministic event trace.
///
/// # Errors
/// Returns an error for invalid geometry, zero generation rates, or overflowing memory arithmetic.
pub fn replay(config:&Config, mut requests:Vec<Request>)->Result<Metrics,SimError>{
 if config.block.tokens==0 || config.device.capacity_bytes<=config.device.reserved_bytes || config.head.bytes_per_element==0 { return Err(SimError::Invalid("zero block/element size or no usable capacity")); }
 requests.sort_by(|a,b| a.arrival.cmp(&b.arrival).then(a.id.cmp(&b.id)));
 let bpt=config.bytes_per_token()?; let block_bytes=mul(bpt,config.block.tokens)?; let capacity=config.device.capacity_bytes-config.device.reserved_bytes;
 let mut active:BTreeMap<String,Active>=BTreeMap::new(); let mut free:BTreeSet<u64>=BTreeSet::new(); let mut next=0_u64; let mut allocated=0_u64; let mut peak=0_u64; let mut evictions=0; let mut outcomes=Vec::new(); let mut trace=Vec::new(); let mut fragmentation=0;
 for req in requests { if req.tokens_per_tick==0 { return Err(SimError::Invalid("tokens_per_tick must be positive")); }
   let now=req.arrival; let done:Vec<_>=active.iter().filter(|(_,r)| r.end<=now).map(|(k,_)|k.clone()).collect(); for id in done { if let Some(r)=active.remove(&id){let bytes=mul(r.blocks.len() as u64,block_bytes)?; allocated-=bytes; for block_id in r.blocks {free.insert(block_id);} trace.push(format!("{now}:release:{id}:{bytes}"));} }
   let total=add(req.prompt_tokens,req.generation_tokens)?; let blocks=if total==0 {0} else {add(total,config.block.tokens-1)?/config.block.tokens}; let bytes=mul(blocks,block_bytes)?;
   while add(allocated,bytes)?>capacity && matches!(config.eviction,EvictionPolicy::Oldest) && !active.is_empty(){ let victim=active.iter().min_by_key(|(_,r)|(r.since,r.id.clone())).map(|(k,_)|k.clone()).ok_or(SimError::Invalid("eviction selection"))?; let r=active.remove(&victim).ok_or(SimError::Invalid("eviction removal"))?; let reclaimed=mul(r.blocks.len() as u64,block_bytes)?; allocated-=reclaimed; for block_id in r.blocks {free.insert(block_id);} evictions+=1; trace.push(format!("{now}:evict:{victim}:{reclaimed}")); }
   if add(allocated,bytes)?>capacity { outcomes.push(Outcome{id:req.id.clone(),admitted:false,reason:Some(if bytes>capacity {"request_exceeds_capacity"}else{"capacity_exhausted"}.into()),allocated_bytes:0}); trace.push(format!("{now}:reject:{}",req.id)); continue; }
   let mut allocated_blocks=Vec::new(); for _ in 0..blocks { let selected=match config.free_policy { FreePolicy::FirstFit=>free.iter().next().copied(), FreePolicy::SmallestFit=>free.iter().next_back().copied() }; if let Some(item)=selected {free.remove(&item);allocated_blocks.push(item);} else {allocated_blocks.push(next);next=add(next,1)?;} }
   allocated=add(allocated,bytes)?; peak=peak.max(allocated); fragmentation=add(fragmentation, mul(blocks*config.block.tokens-total,bpt)?)?;
   let duration=req.lifetime.max(1).max(add(total,req.tokens_per_tick-1)?/req.tokens_per_tick); let end=add(now,duration)?; let block_ids=allocated_blocks.iter().map(u64::to_string).collect::<Vec<_>>().join(","); active.insert(req.id.clone(),Active{id:req.id.clone(),blocks:allocated_blocks,since:now,end}); outcomes.push(Outcome{id:req.id.clone(),admitted:true,reason:None,allocated_bytes:bytes}); trace.push(format!("{now}:admit:{}:{bytes}:[{block_ids}]",req.id));
 }
 #[allow(clippy::cast_precision_loss)] let utilization=if capacity==0 {0.0} else {peak as f64/capacity as f64}; Ok(Metrics{peak_allocated_bytes:peak,allocated_bytes:allocated,utilization,evictions,fragmentation_bytes:fragmentation,outcomes,trace})
}

#[cfg(test)]
mod tests {
 use super::*;
 fn config(capacity:u64,eviction:EvictionPolicy)->Config{Config{device:Device{capacity_bytes:capacity,reserved_bytes:0},layers:Layer{count:1},head:Head{kv_heads:1,dimension:1,bytes_per_element:1},block:Block{tokens:4},free_policy:FreePolicy::FirstFit,eviction}}
 fn req(id:&str,arrival:u64,tokens:u64,lifetime:u64)->Request{Request{id:id.into(),arrival,prompt_tokens:tokens,generation_tokens:0,tokens_per_tick:1,lifetime}}
 #[test] fn admission_reuse_and_rejection_respect_capacity(){let m=replay(&config(16,EvictionPolicy::Reject),vec![req("a",0,4,20),req("b",1,4,20),req("c",2,1,1)]).unwrap();assert_eq!(m.peak_allocated_bytes,16);assert_eq!(m.outcomes[2].reason.as_deref(),Some("capacity_exhausted"));assert!(m.allocated_bytes<=16);}
 #[test] fn oldest_eviction_is_reported_deterministically(){let mut a=req("a",0,4,20);a.tokens_per_tick=4;let mut b=req("b",1,4,20);b.tokens_per_tick=4;let mut c=req("c",2,4,20);c.tokens_per_tick=4;let m=replay(&config(16,EvictionPolicy::Oldest),vec![a,b,c]).unwrap();assert_eq!(m.evictions,1);assert!(m.trace.iter().any(|e|e=="2:evict:a:8"));}
}
