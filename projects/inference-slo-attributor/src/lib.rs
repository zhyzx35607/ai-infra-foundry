use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Phase { Lifecycle, Queueing, Prefill, Decode, Transport }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum EventKind { Start, End }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceEvent {
    pub schema_version: u32,
    pub trace_id: String,
    pub request_id: String,
    pub span_id: String,
    pub phase: Phase,
    pub event: EventKind,
    pub timestamp_ns: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic { pub code: String, pub detail: String }

#[derive(Clone, Debug, Serialize)]
pub struct RequestResult {
    pub trace_id: String,
    pub request_id: String,
    pub latency_ns: Option<u64>,
    pub phases_ns: BTreeMap<Phase, u64>,
    pub diagnostics: Vec<Diagnostic>,
    pub deadline_miss: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub objective_ns: u64,
    pub requests: Vec<RequestResult>,
    pub analyzed: usize,
    pub incomplete: usize,
    pub deadline_misses: usize,
    pub latency_quantiles_ns: BTreeMap<String, u64>,
    pub phase_totals_ns: BTreeMap<Phase, u64>,
}

#[derive(Clone, Debug)]
pub struct Limits { pub max_line_bytes: usize, pub max_requests: usize, pub max_events_per_request: usize }
impl Default for Limits { fn default() -> Self { Self { max_line_bytes: 64 * 1024, max_requests: 100_000, max_events_per_request: 10_000 } } }

#[derive(Default)]
struct Request { trace: String, events: Vec<TraceEvent> }

pub fn parse_line(line: &str, max_bytes: usize) -> Result<TraceEvent, String> {
    if line.len() > max_bytes { return Err("line_too_large".into()); }
    let event: TraceEvent = serde_json::from_str(line).map_err(|e| format!("malformed_event: {e}"))?;
    if event.schema_version != SCHEMA_VERSION { return Err("unsupported_schema_version".into()); }
    for (field, value) in [("trace_id", &event.trace_id), ("request_id", &event.request_id), ("span_id", &event.span_id)] {
        if value.is_empty() || value.len() > 256 { return Err(format!("invalid_{field}")); }
    }
    Ok(event)
}

pub fn analyze<I>(events: I, objective_ns: u64, limits: &Limits) -> Report where I: IntoIterator<Item=Result<TraceEvent, String>> {
    let mut groups: BTreeMap<(String, String), Request> = BTreeMap::new();
    let mut input_diags = Vec::new();
    let mut rejected = 0usize;
    for (index, item) in events.into_iter().enumerate() {
        match item {
            Err(e) => { input_diags.push(Diagnostic { code: e.split(':').next().unwrap_or("malformed_event").to_string(), detail: format!("input record {}: {e}", index + 1) }); rejected += 1; }
            Ok(ev) => {
                let key = (ev.trace_id.clone(), ev.request_id.clone());
                if !groups.contains_key(&key) && groups.len() >= limits.max_requests { input_diags.push(Diagnostic { code: "request_limit_exceeded".into(), detail: format!("input record {}", index + 1) }); rejected += 1; continue; }
                let req = groups.entry(key).or_insert_with(|| Request { trace: ev.trace_id.clone(), events: Vec::new() });
                if req.events.len() >= limits.max_events_per_request { input_diags.push(Diagnostic { code: "event_limit_exceeded".into(), detail: format!("request {}", ev.request_id) }); rejected += 1; continue; }
                req.events.push(ev);
            }
        }
    }
    let mut results = Vec::new();
    for ((_, id), mut req) in groups {
        req.events.sort_by_key(|e| (e.timestamp_ns, e.span_id.clone(), e.event));
        let mut diagnostics = Vec::new();
        let mut spans: BTreeMap<String, (Phase, Option<u64>, Option<u64>)> = BTreeMap::new();
        for ev in &req.events {
            let span = spans.entry(ev.span_id.clone()).or_insert((ev.phase, None, None));
            if span.0 != ev.phase { push_diag(&mut diagnostics, "span_phase_conflict", ev.span_id.clone()); continue; }
            let slot = match ev.event { EventKind::Start => &mut span.1, EventKind::End => &mut span.2 };
            if slot.replace(ev.timestamp_ns).is_some() { push_diag(&mut diagnostics, "duplicate_span_boundary", ev.span_id.clone()); }
        }
        let starts: Vec<u64> = spans.values().filter_map(|(_, s, _)| *s).collect();
        let ends: Vec<u64> = spans.values().filter_map(|(_, _, e)| *e).collect();
        let start = starts.iter().copied().min();
        let end = ends.iter().copied().max();
        let mut intervals: BTreeMap<Phase, Vec<(u64,u64)>> = BTreeMap::new();
        for (sid, (phase, s, e)) in spans {
            match (s,e) {
                (Some(a),Some(b)) if b >= a => { if b > a && phase != Phase::Lifecycle { intervals.entry(phase).or_default().push((a,b)); } }
                (Some(_),Some(_)) => push_diag(&mut diagnostics,"clock_anomaly",sid),
                (None,Some(_)) => push_diag(&mut diagnostics,"missing_span_start",sid),
                (Some(_),None) => push_diag(&mut diagnostics,"missing_span_end",sid),
                _ => {}
            }
        }
        let latency = match (start,end) { (Some(a),Some(b)) if b >= a => Some(b-a), (Some(_),Some(_)) => { push_diag(&mut diagnostics,"clock_anomaly","request lifecycle".into()); None }, _ => None };
        if start.is_none() { push_diag(&mut diagnostics,"missing_request_start",id.clone()); }
        if end.is_none() { push_diag(&mut diagnostics,"missing_request_end",id.clone()); }
        let mut phases_ns = BTreeMap::new();
        let mut all: Vec<(u64,u64,Phase)> = Vec::new();
        for (phase, mut ranges) in intervals {
            ranges.sort_unstable();
            let mut merged: Vec<(u64,u64)> = Vec::new();
            for (a,b) in ranges {
                if let Some(last) = merged.last_mut() {
                    if a < last.1 { push_diag(&mut diagnostics,"overlap",format!("{phase:?} intervals overlap")); last.1 = last.1.max(b); continue; }
                    if a > last.1 { push_diag(&mut diagnostics,"gap",format!("{phase:?} gap {}ns",a-last.1)); }
                }
                merged.push((a,b));
            }
            let total = merged.iter().map(|(a,b)| b-a).sum();
            phases_ns.insert(phase, total);
            all.extend(merged.into_iter().map(|(a,b)|(a,b,phase)));
        }
        all.sort_unstable_by_key(|r| (r.0,r.1));
        for pair in all.windows(2) { if pair[1].0 < pair[0].1 && pair[0].2 != pair[1].2 { push_diag(&mut diagnostics,"overlap",format!("{:?} and {:?}",pair[0].2,pair[1].2)); } }
        if !diagnostics.iter().any(|d| d.code == "overlap") {
            if let (Some(a),Some(b)) = (start,end) { let mut cursor=a; for &(x,y,_) in &all { if x > cursor { push_diag(&mut diagnostics,"gap",format!("unattributed interval {}ns",x-cursor)); } cursor=cursor.max(y); } if b>cursor { push_diag(&mut diagnostics,"gap",format!("unattributed interval {}ns",b-cursor)); } }
        }
        let deadline_miss = latency.map(|n| n > objective_ns);
        results.push(RequestResult { trace_id:req.trace, request_id:id, latency_ns:latency, phases_ns, diagnostics, deadline_miss });
    }
    let mut latencies: Vec<u64> = results.iter().filter_map(|r| r.latency_ns).collect(); latencies.sort_unstable();
    let mut quantiles=BTreeMap::new(); for (name,p) in [("p50",0.50),("p90",0.90),("p99",0.99)] { if !latencies.is_empty() { quantiles.insert(name.into(),latencies[((latencies.len()-1) as f64*p).ceil() as usize]); } }
    let mut totals=BTreeMap::new(); for r in &results { for (p,n) in &r.phases_ns { *totals.entry(*p).or_insert(0u64)+=*n; } }
    let incomplete=results.iter().filter(|r|r.latency_ns.is_none() || r.diagnostics.iter().any(|d| d.code.starts_with("missing_") || d.code=="clock_anomaly")).count()+rejected;
    let misses=results.iter().filter(|r|r.deadline_miss==Some(true)).count();
    for r in &mut results { if r.diagnostics.is_empty() && !input_diags.is_empty() { r.diagnostics.extend(input_diags.iter().cloned()); } }
    let _ = input_diags;
    Report { schema_version:SCHEMA_VERSION, objective_ns, analyzed:latencies.len(), incomplete, deadline_misses:misses, latency_quantiles_ns:quantiles, phase_totals_ns:totals, requests:results }
}

fn push_diag(out:&mut Vec<Diagnostic>, code:&str, detail:String) { if !out.iter().any(|d|d.code==code && d.detail==detail) { out.push(Diagnostic{code:code.into(),detail}); } }

#[cfg(test)]
mod tests {
    use super::*;
    fn e(req:&str,span:&str,phase:Phase,event:EventKind,t:u64)->Result<TraceEvent,String>{ Ok(TraceEvent{schema_version:1,trace_id:"t".into(),request_id:req.into(),span_id:span.into(),phase,event,timestamp_ns:t}) }
    #[test]
    fn reconstructs_phases_deadline_and_incomplete_clock_diagnostics() {
        let events=vec![e("ok","q",Phase::Queueing,EventKind::Start,0),e("ok","q",Phase::Queueing,EventKind::End,10),e("ok","p",Phase::Prefill,EventKind::Start,10),e("ok","p",Phase::Prefill,EventKind::End,30),e("ok","d",Phase::Decode,EventKind::Start,30),e("ok","d",Phase::Decode,EventKind::End,70),e("ok","x",Phase::Transport,EventKind::Start,70),e("ok","x",Phase::Transport,EventKind::End,80),e("partial","q",Phase::Queueing,EventKind::Start,1),e("bad","z",Phase::Decode,EventKind::Start,9),e("bad","z",Phase::Decode,EventKind::End,4)];
        let r=analyze(events,75,&Limits::default()); assert_eq!(r.analyzed,1); assert_eq!(r.deadline_misses,1); assert_eq!(r.phase_totals_ns.values().sum::<u64>(),80);
        let partial=r.requests.iter().find(|x|x.request_id=="partial").unwrap(); assert!(partial.diagnostics.iter().any(|d|d.code=="missing_request_end"));
        let bad=r.requests.iter().find(|x|x.request_id=="bad").unwrap(); assert!(bad.diagnostics.iter().any(|d|d.code=="clock_anomaly"));
    }
    #[test]
    fn bounded_parser_rejects_large_and_wrong_version() { assert_eq!(parse_line("{}",1).unwrap_err(),"line_too_large"); let raw=r#"{"schema_version":2,"trace_id":"t","request_id":"r","span_id":"s","phase":"decode","event":"start","timestamp_ns":0}"#; assert_eq!(parse_line(raw,1024).unwrap_err(),"unsupported_schema_version"); }
}
