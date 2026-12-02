use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub block_size: u64,
    pub capacity_blocks: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkloadConfig {
    pub seed: u64,
    pub requests: usize,
    pub max_prompt_tokens: u64,
    pub max_generation_tokens: u64,
    pub arrival_interval: u64,
    pub max_lifetime: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Arrive { at: u64, id: String, prompt_tokens: u64, max_generation_tokens: u64, lifetime: u64 },
    Grow { at: u64, id: String, tokens: u64 },
    Complete { at: u64, id: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trace { pub config: Config, pub events: Vec<Event> }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum Policy { FirstFit, BestFit }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Failure { pub at: u64, pub request_id: String, pub reason: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub policy: Policy,
    pub capacity_blocks: usize,
    pub peak_allocated_blocks: usize,
    pub peak_active_tokens: u64,
    pub total_active_token_steps: u64,
    pub total_allocated_token_steps: u64,
    pub internal_fragmentation_token_steps: u64,
    pub allocation_failures: u64,
    pub failures: Vec<Failure>,
    pub placement_checksum: u64,
    pub allocation_layout: Vec<(String, Vec<usize>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SimError { InvalidConfig, TimeWentBackwards, DuplicateRequest(String), UnknownRequest(String), InvalidGrowth(String), ArithmeticOverflow }
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for SimError {}

#[derive(Clone)] struct Active { tokens: u64, max_tokens: u64, blocks: Vec<usize> }

pub fn simulate(trace: &Trace, policy: Policy) -> Result<Report, SimError> {
    if trace.config.block_size == 0 || trace.config.capacity_blocks == 0 { return Err(SimError::InvalidConfig); }
    let mut free: BTreeSet<usize> = (0..trace.config.capacity_blocks).collect();
    let mut active = BTreeMap::<String, Active>::new();
    let (mut previous, mut peak_blocks, mut peak_tokens, mut token_steps, mut alloc_steps, mut frag_steps) = (0u64,0usize,0u64,0u64,0u64,0u64);
    let mut failures=Vec::new();
    let mut placement_checksum=0u64;
    let mut allocation_layout=Vec::new();
    for event in &trace.events {
        let at = match event { Event::Arrive{at,..}|Event::Grow{at,..}|Event::Complete{at,..} => *at };
        if at < previous { return Err(SimError::TimeWentBackwards); }
        let elapsed=at-previous;
        let live_tokens=active.values().try_fold(0u64, |sum,r| sum.checked_add(r.tokens)).ok_or(SimError::ArithmeticOverflow)?;
        let used_blocks=trace.config.capacity_blocks-free.len();
        token_steps=token_steps.checked_add(live_tokens.checked_mul(elapsed).ok_or(SimError::ArithmeticOverflow)?).ok_or(SimError::ArithmeticOverflow)?;
        alloc_steps=alloc_steps.checked_add((used_blocks as u64).checked_mul(trace.config.block_size).and_then(|v|v.checked_mul(elapsed)).ok_or(SimError::ArithmeticOverflow)?).ok_or(SimError::ArithmeticOverflow)?;
        frag_steps=frag_steps.checked_add(((used_blocks as u64).checked_mul(trace.config.block_size).ok_or(SimError::ArithmeticOverflow)?.checked_sub(live_tokens).ok_or(SimError::ArithmeticOverflow)?).checked_mul(elapsed).ok_or(SimError::ArithmeticOverflow)?).ok_or(SimError::ArithmeticOverflow)?;
        previous=at;
        match event {
            Event::Arrive{id,prompt_tokens,max_generation_tokens,..} => {
                if active.contains_key(id) { return Err(SimError::DuplicateRequest(id.clone())); }
                let max_tokens=prompt_tokens.checked_add(*max_generation_tokens).ok_or(SimError::ArithmeticOverflow)?;
                let blocks=blocks_for(*prompt_tokens,trace.config.block_size)?;
                if blocks>free.len() { failures.push(Failure{at,request_id:id.clone(),reason:"capacity_exhausted".into()}); active.insert(id.clone(),Active{tokens:0,max_tokens,blocks:Vec::new()}); continue; }
                let allocated=take_blocks(&mut free,blocks,policy);
                placement_checksum=placement_checksum.wrapping_add(allocated.iter().map(|b|(*b as u64+1).wrapping_mul(id.bytes().map(u64::from).sum::<u64>())).sum::<u64>());
                allocation_layout.push((id.clone(),allocated.clone()));
                active.insert(id.clone(),Active{tokens:*prompt_tokens,max_tokens,blocks:allocated});
            }
            Event::Grow{id,tokens,..} => {
                let req=active.get_mut(id).ok_or_else(||SimError::UnknownRequest(id.clone()))?;
                let new_tokens=req.tokens.checked_add(*tokens).ok_or(SimError::ArithmeticOverflow)?;
                if new_tokens>req.max_tokens { return Err(SimError::InvalidGrowth(id.clone())); }
                if req.blocks.is_empty() { failures.push(Failure{at,request_id:id.clone(),reason:"request_unallocated".into()}); continue; }
                let wanted=blocks_for(new_tokens,trace.config.block_size)?;
                let additional=wanted-req.blocks.len();
                if additional>free.len() { failures.push(Failure{at,request_id:id.clone(),reason:"capacity_exhausted".into()}); continue; }
                let added=take_blocks(&mut free,additional,policy);
                placement_checksum=placement_checksum.wrapping_add(added.iter().map(|b|(*b as u64+1).wrapping_mul(id.bytes().map(u64::from).sum::<u64>())).sum::<u64>());
                req.blocks.extend(added); req.tokens=new_tokens;
            }
            Event::Complete{id,..} => { let req=active.remove(id).ok_or_else(||SimError::UnknownRequest(id.clone()))?; free.extend(req.blocks); }
        }
        let blocks=trace.config.capacity_blocks-free.len();
        let tokens=active.values().map(|r|r.tokens).sum();
        peak_blocks=peak_blocks.max(blocks); peak_tokens=peak_tokens.max(tokens);
    }
    let failures_count=failures.len() as u64;
    Ok(Report{policy,capacity_blocks:trace.config.capacity_blocks,peak_allocated_blocks:peak_blocks,peak_active_tokens:peak_tokens,total_active_token_steps:token_steps,total_allocated_token_steps:alloc_steps,internal_fragmentation_token_steps:frag_steps,allocation_failures:failures_count,failures,placement_checksum,allocation_layout})
}
fn blocks_for(tokens:u64,size:u64)->Result<usize,SimError>{ usize::try_from(tokens.checked_add(size-1).ok_or(SimError::ArithmeticOverflow)?/size).map_err(|_|SimError::ArithmeticOverflow) }
fn take_blocks(free:&mut BTreeSet<usize>,count:usize,policy:Policy)->Vec<usize>{
    if count == 0 { return Vec::new(); }
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for block in free.iter().copied() {
        if let Some(last) = runs.last_mut() {
            if last.last().is_some_and(|previous| previous + 1 == block) { last.push(block); continue; }
        }
        runs.push(vec![block]);
    }
    let mut result=Vec::with_capacity(count);
    while result.len()<count {
        let remaining=count-result.len();
        let candidate=match policy {
            Policy::FirstFit=>runs.iter().position(|run|run.len()>=remaining),
            Policy::BestFit=>runs.iter().enumerate().filter(|(_,run)|run.len()>=remaining).min_by_key(|(_,run)|run.len()).map(|(index,_)|index),
        }.or_else(||runs.iter().position(|run|!run.is_empty()));
        let Some(index)=candidate else { break; };
        let take=remaining.min(runs[index].len());
        let offset=if policy==Policy::BestFit { runs[index].len()-take } else { 0 };
        result.extend(runs[index].drain(offset..offset+take));
    }
    for block in &result { free.remove(block); }
    result
}

pub fn seeded_trace(config:Config, workload:WorkloadConfig)->Trace {
    let mut rng=workload.seed; let mut next=|| { rng^=rng<<13; rng^=rng>>7; rng^=rng<<17; rng };
    let mut events=Vec::new();
    for i in 0..workload.requests {
        let at=(i as u64).saturating_mul(workload.arrival_interval);
        let prompt=1+next()%workload.max_prompt_tokens.max(1);
        let generation=next()%workload.max_generation_tokens.saturating_add(1).max(1);
        let lifetime=1+next()%workload.max_lifetime.max(1);
        let id=format!("r{i:04}");
        events.push(Event::Arrive{at,id:id.clone(),prompt_tokens:prompt,max_generation_tokens:generation,lifetime});
        let expiry=at.saturating_add(lifetime);
        for step in 1..=generation { let grow_at=at.saturating_add(step); if grow_at<expiry { events.push(Event::Grow{at:grow_at,id:id.clone(),tokens:1}); } }
        events.push(Event::Complete{at:expiry,id});
    }
    events.sort_by_key(|e| match e {Event::Arrive{at,..}|Event::Grow{at,..}|Event::Complete{at,..}=>*at});
    Trace{config,events}
}

#[cfg(test)] mod tests {
 use super::*;
 #[test] fn policy_reuse_differs_on_fragmented_trace_and_accounting_holds(){
  let t=Trace{config:Config{block_size:1,capacity_blocks:12},events:vec![Event::Arrive{at:0,id:"a".into(),prompt_tokens:3,max_generation_tokens:0,lifetime:10},Event::Arrive{at:0,id:"b".into(),prompt_tokens:2,max_generation_tokens:0,lifetime:2},Event::Arrive{at:0,id:"c".into(),prompt_tokens:3,max_generation_tokens:0,lifetime:10},Event::Arrive{at:0,id:"d".into(),prompt_tokens:1,max_generation_tokens:0,lifetime:10},Event::Complete{at:1,id:"a".into()},Event::Arrive{at:2,id:"e".into(),prompt_tokens:2,max_generation_tokens:0,lifetime:3},Event::Complete{at:5,id:"e".into()},Event::Complete{at:10,id:"b".into()},Event::Complete{at:10,id:"c".into()},Event::Complete{at:10,id:"d".into()}]};
  let a=simulate(&t,Policy::FirstFit).unwrap(); let b=simulate(&t,Policy::BestFit).unwrap(); assert_eq!(a.allocation_failures,0); assert_eq!(a.total_allocated_token_steps-a.total_active_token_steps,a.internal_fragmentation_token_steps); assert_ne!(a.allocation_layout, b.allocation_layout, "first={:?}, best={:?}", a.allocation_layout,b.allocation_layout);
 }
 #[test] fn seeded_trace_is_reproducible(){let c=Config{block_size:8,capacity_blocks:10};let w=WorkloadConfig{seed:42,requests:20,max_prompt_tokens:24,max_generation_tokens:12,arrival_interval:2,max_lifetime:8};assert_eq!(seeded_trace(c.clone(),w.clone()),seeded_trace(c,w));}
}
