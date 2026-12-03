use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, HashMap, VecDeque}, io::BufRead};

pub const DEFAULT_MAX_RECORDS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReadEvent {
    pub timestamp: u64,
    pub file: String,
    pub offset: u64,
    #[serde(default = "one")]
    pub length: u64,
}
fn one() -> u64 { 1 }

pub fn read_trace<R: BufRead>(reader: R, max_records: usize) -> Result<Vec<ReadEvent>, String> {
    let mut events = Vec::new();
    for (line_idx, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", line_idx + 1))?;
        if line.trim().is_empty() { continue; }
        if events.len() == max_records { return Err(format!("trace exceeds limit of {max_records} records")); }
        let event: ReadEvent = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_idx + 1))?;
        if event.file.is_empty() { return Err(format!("line {}: file must not be empty", line_idx + 1)); }
        if event.length == 0 { return Err(format!("line {}: length must be positive", line_idx + 1)); }
        event.offset.checked_add(event.length - 1).ok_or_else(|| format!("line {}: offset range overflows", line_idx + 1))?;
        events.push(event);
    }
    events.sort_by_key(|e| e.timestamp);
    Ok(events)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Replacement { #[default] Lru, Fifo }

#[derive(Clone, Debug)]
pub struct Config { pub page_size: u64, pub cache_pages: usize, pub replacement: Replacement, pub readahead_pages: usize }
impl Default for Config { fn default() -> Self { Self { page_size: 4096, cache_pages: 256, replacement: Replacement::Lru, readahead_pages: 0 } } }

#[derive(Clone, Debug, Default, Serialize)]
pub struct Metrics { pub references: u64, pub faults: u64, pub hits: u64, pub evictions: u64, pub readahead_pages: u64, pub wasted_readahead: u64 }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub config: ConfigReport, pub aggregate: Metrics, pub files: BTreeMap<String, Metrics> }
#[derive(Clone, Debug, Serialize)]
pub struct ConfigReport { pub page_size: u64, pub cache_pages: usize, pub replacement: Replacement, pub readahead_pages: usize }

pub fn simulate(events: &[ReadEvent], config: &Config) -> Result<Report, String> {
    if config.page_size == 0 { return Err("page size must be positive".into()); }
    if config.cache_pages == 0 { return Err("cache capacity must be positive".into()); }
    let mut cache: HashMap<(String,u64), bool> = HashMap::new();
    let mut order: VecDeque<(String,u64)> = VecDeque::new();
    let mut files = BTreeMap::<String, Metrics>::new();
    let mut aggregate = Metrics::default();
    for event in events {
        let first = event.offset / config.page_size;
        let last = (event.offset + event.length - 1) / config.page_size;
        for page in first..=last {
            access(&event.file, page, false, config, &mut cache, &mut order, &mut aggregate, &mut files);
        }
    }
    Ok(Report { config: ConfigReport { page_size: config.page_size, cache_pages: config.cache_pages, replacement: config.replacement, readahead_pages: config.readahead_pages }, aggregate, files })
}

#[allow(clippy::too_many_arguments)]
fn access(file: &str, page: u64, prefetched: bool, cfg: &Config, cache: &mut HashMap<(String,u64),bool>, order: &mut VecDeque<(String,u64)>, all: &mut Metrics, by_file: &mut BTreeMap<String,Metrics>) {
    let key=(file.to_owned(),page);
    if let Some(was_prefetched)=cache.get(&key).copied() {
        if !prefetched { let m=by_file.entry(file.to_owned()).or_default(); m.references+=1; all.references+=1; m.hits+=1; all.hits+=1; }
        if was_prefetched { cache.insert(key.clone(),false); }
        if matches!(cfg.replacement,Replacement::Lru) { order.retain(|v| v != &key); order.push_back(key); }
        return;
    }
    if !prefetched { let m=by_file.entry(file.to_owned()).or_default(); m.references+=1; all.references+=1; m.faults+=1; all.faults+=1; }
    if cfg.cache_pages == 0 { return; }
    if cache.len() >= cfg.cache_pages {
        if let Some(old)=order.pop_front() { if cache.remove(&old).is_some() { by_file.entry(file.to_owned()).or_default().evictions+=1; all.evictions+=1; } }
    }
    cache.insert(key.clone(),prefetched); order.push_back(key);
    if prefetched { by_file.entry(file.to_owned()).or_default().readahead_pages+=1; all.readahead_pages+=1; }
    if !prefetched {
        for ahead in 1..=cfg.readahead_pages { let Some(next)=page.checked_add(ahead as u64) else { break; }; let k=(file.to_owned(),next); if cache.contains_key(&k) { continue; }
            if cache.len() >= cfg.cache_pages { if let Some(old)=order.pop_front() { let was_prefetched=cache.remove(&old)==Some(true); if was_prefetched { by_file.entry(old.0.clone()).or_default().wasted_readahead+=1; all.wasted_readahead+=1; } by_file.entry(file.to_owned()).or_default().evictions+=1; all.evictions+=1; } }
            cache.insert(k.clone(),true); order.push_back(k); by_file.entry(file.to_owned()).or_default().readahead_pages+=1; all.readahead_pages+=1;
        }
    }
}

#[derive(Clone, Copy)]
pub enum Pattern { Sequential, Random, Strided }
pub fn synthetic(count: usize, seed: u64, pattern: Pattern) -> Vec<ReadEvent> {
    let mut state=seed; let mut events=Vec::with_capacity(count); let mut page=0u64;
    for i in 0..count { let p=match pattern { Pattern::Sequential=>{let p=page; page+=1;p}, Pattern::Strided=>{let p=page;page+=4;p}, Pattern::Random=>{state^=state<<13;state^=state>>7;state^=state<<17;state%count.max(1) as u64} };
        events.push(ReadEvent { timestamp:i as u64, file:"synthetic.dat".into(), offset:p.saturating_mul(4096), length:1 }); }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn ingestion_sorts_validates_and_bounds() {
        let data="{\"timestamp\":2,\"file\":\"b\",\"offset\":0}\n{\"timestamp\":1,\"file\":\"a\",\"offset\":4}\n";
        let events=read_trace(data.as_bytes(),2).unwrap(); assert_eq!(events[0].timestamp,1);
        assert!(read_trace(data.as_bytes(),1).unwrap_err().contains("limit"));
        assert!(read_trace(b"{\"timestamp\":1,\"file\":\"\",\"offset\":0}".as_slice(),2).is_err());
    }
    #[test] fn sequential_readahead_reduces_faults_and_random_waste_is_bounded() {
        let seq=synthetic(32,1,Pattern::Sequential); let no=simulate(&seq,&Config {cache_pages:64,..Config::default()}).unwrap();
        let yes=simulate(&seq,&Config {cache_pages:64,readahead_pages:3,..Config::default()}).unwrap(); assert!(yes.aggregate.faults < no.aggregate.faults);
        let random=synthetic(32,7,Pattern::Random); let r=simulate(&random,&Config {cache_pages:64,readahead_pages:2,..Config::default()}).unwrap(); assert!(r.aggregate.wasted_readahead <= r.aggregate.readahead_pages);
    }
}
