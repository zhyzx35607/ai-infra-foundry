use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub capacity_pages: usize,
    pub initial_window: usize,
    pub max_window: usize,
    pub writeback_threshold: usize,
}

impl Default for Config {
    fn default() -> Self { Self { capacity_pages: 64, initial_window: 2, max_window: 16, writeback_threshold: 8 } }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Access { pub file: String, pub page: u64, #[serde(default)] pub write: bool }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload { pub accesses: Vec<Access> }

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Metrics {
    pub accesses: usize, pub hits: usize, pub misses: usize, pub prefetched_pages: usize,
    pub prefetched_used: usize, pub read_pages: usize, pub demand_read_pages: usize,
    pub writeback_events: usize, pub written_pages: usize, pub dirty_pages: usize,
    pub hit_rate: f64, pub prefetched_use_ratio: f64, pub read_amplification: f64,
    pub events: Vec<EventMetrics>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventMetrics { pub access: Access, pub hit: bool, pub prefetched: usize, pub dirty_pages: usize, pub writeback_pages: usize, pub read_pages: usize }

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key(String, u64);

pub fn simulate(workload: &Workload, config: &Config, readahead: bool) -> Metrics {
    let mut cache: HashSet<Key> = HashSet::new();
    let mut dirty = HashSet::new();
    let mut previous: HashMap<String, u64> = HashMap::new();
    let mut windows: HashMap<String, usize> = HashMap::new();
    let mut prefetched = HashSet::new();
    let mut used = HashSet::new();
    let (mut hits, mut misses, mut reads, mut demand_reads, mut wb_events, mut written) = (0,0,0,0,0,0);
    let mut events = Vec::with_capacity(workload.accesses.len());
    for access in &workload.accesses {
        let key = Key(access.file.clone(), access.page);
        let hit = cache.contains(&key);
        let mut wb = 0;
        let mut prefetch_count = 0;
        let mut event_reads = 0;
        if hit { hits += 1; if prefetched.contains(&key) { used.insert(key.clone()); } }
        else {
            misses += 1; reads += 1; demand_reads += 1; event_reads += 1;
            insert(&mut cache, &mut dirty, key.clone(), config.capacity_pages);
        }
        if access.write { dirty.insert(key.clone()); }
        if readahead {
            let sequential = previous.get(&access.file).is_some_and(|p| *p + 1 == access.page);
            let window = if sequential { let w=windows.entry(access.file.clone()).or_insert(config.initial_window); *w=(*w * 2).min(config.max_window.max(1)); *w } else { windows.insert(access.file.clone(), config.initial_window.max(1)); config.initial_window.max(1) };
            previous.insert(access.file.clone(), access.page);
            if sequential {
                for offset in 1..=window {
                    let p=access.page.saturating_add(offset as u64); let k=Key(access.file.clone(),p);
                    if !cache.contains(&k) { insert(&mut cache,&mut dirty,k.clone(),config.capacity_pages); prefetched.insert(k); reads+=1; event_reads+=1; prefetch_count+=1; }
                }
            }
        }
        if dirty.len() >= config.writeback_threshold.max(1) { wb=dirty.len(); dirty.clear(); wb_events+=1; written+=wb; }
        events.push(EventMetrics { access: access.clone(), hit, prefetched: prefetch_count, dirty_pages: dirty.len(), writeback_pages: wb, read_pages: event_reads });
    }
    let n=workload.accesses.len();
    Metrics { accesses:n,hits,misses,prefetched_pages:prefetched.len(),prefetched_used:used.len(),read_pages:reads,demand_read_pages:demand_reads,writeback_events:wb_events,written_pages:written,dirty_pages:dirty.len(),hit_rate:ratio(hits,n),prefetched_use_ratio:ratio(used.len(),prefetched.len()),read_amplification:ratio(reads,demand_reads),events }
}
fn ratio(a:usize,b:usize)->f64 { if b==0 {0.0} else {a as f64/b as f64} }
fn insert(cache:&mut HashSet<Key>,dirty:&mut HashSet<Key>,key:Key,capacity:usize) { if capacity==0{return}
 if cache.len()>=capacity { if let Some(v)=cache.iter().next().cloned(){cache.remove(&v);dirty.remove(&v);} } cache.insert(key); }

pub fn run_json(input: &str) -> Result<String, Box<dyn std::error::Error>> {
    #[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Request { workload: Workload, #[serde(default)] config: Config, #[serde(default)] policies: Vec<bool> }
    let request:Request=serde_json::from_str(input)?;
    if request.workload.accesses.len()>1_000_000 { return Err("trace exceeds 1,000,000 accesses".into()); }
    let policies=if request.policies.is_empty(){vec![false,true]}else{request.policies};
    let results:Vec<_>=policies.into_iter().map(|enabled| (if enabled{"readahead"}else{"demand"},simulate(&request.workload,&request.config,enabled))).collect();
    Ok(serde_json::to_string_pretty(&results)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trace(pages:&[u64])->Workload { Workload{accesses:pages.iter().map(|p|Access{file:"f".into(),page:*p,write:false}).collect()} }
    #[test] fn sequential_prefetch_helps_and_unused_prefetch_is_accounted() {
        let cfg=Config{capacity_pages:64,initial_window:2,max_window:8,writeback_threshold:8};
        let seq=trace(&(0..20).collect::<Vec<_>>());
        let a=simulate(&seq,&cfg,false); let b=simulate(&seq,&cfg,true);
        assert!(b.hits>a.hits); assert!(b.prefetched_used>0); assert!(b.read_pages>b.demand_read_pages);
        let random=trace(&[0,20,40,60]); let c=simulate(&random,&cfg,true);
        assert!(c.prefetched_pages==0 || c.prefetched_used<c.prefetched_pages);
    }
    #[test] fn repeated_mixed_and_write_pressure_are_deterministic() {
        let cfg=Config{capacity_pages:3,initial_window:1,max_window:2,writeback_threshold:2};
        let w=Workload{accesses:vec![Access{file:"a".into(),page:1,write:true},Access{file:"b".into(),page:1,write:true},Access{file:"a".into(),page:1,write:false},Access{file:"a".into(),page:9,write:false}]};
        let x=simulate(&w,&cfg,true); assert_eq!(x,simulate(&w,&cfg,true)); assert!(x.writeback_events>0);
    }
}
