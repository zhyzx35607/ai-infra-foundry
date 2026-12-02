//! Deterministic, offline evaluation of HTTP response cacheability and freshness.
use std::collections::BTreeMap;

pub mod parse;

#[derive(Clone, Debug)]
pub struct Config {
    pub heuristic_fraction: f64,
    pub heuristic_max_age: u64,
}
impl Default for Config {
    fn default() -> Self { Self { heuristic_fraction: 0.1, heuristic_max_age: 86_400 } }
}
#[derive(Clone, Debug)]
pub struct Exchange {
    pub request_time: i64,
    pub response_time: i64,
    pub now: i64,
    pub request_headers: BTreeMap<String, String>,
    pub response_headers: BTreeMap<String, String>,
}
#[derive(Clone, Debug)]
pub struct Evaluation {
    pub decision: &'static str,
    pub explanation: Vec<String>,
    pub freshness_lifetime: u64,
    pub current_age: u64,
}
fn header<'a>(h: &'a BTreeMap<String,String>, name: &str) -> Option<&'a str> {
    h.iter().find(|(k,_)| k.eq_ignore_ascii_case(name)).map(|(_,v)| v.as_str())
}
fn directives(v: Option<&str>) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    if let Some(v)=v { for part in v.split(',') { let mut p=part.trim().splitn(2,'='); let key=p.next().unwrap_or("").trim().to_ascii_lowercase(); if !key.is_empty() { out.insert(key,p.next().map(|x|x.trim().trim_matches('"').to_string())); } } }
    out
}
fn number(d:&BTreeMap<String,Option<String>>, k:&str)->Option<u64>{d.get(k)?.as_ref()?.parse().ok()}
pub fn evaluate(x:&Exchange,c:&Config)->Evaluation {
    let req=directives(header(&x.request_headers,"cache-control")); let res=directives(header(&x.response_headers,"cache-control"));
    let mut why=Vec::new();
    let age=header(&x.response_headers,"age").and_then(|v|v.trim().parse::<u64>().ok()).unwrap_or(0);
    let date=header(&x.response_headers,"date").and_then(parse::parse_http_date);
    let apparent=date.map(|d|x.response_time.saturating_sub(d).max(0) as u64).unwrap_or(0);
    let corrected=(x.response_time.saturating_sub(x.request_time).max(0) as u64).saturating_add(age);
    let current=apparent.max(corrected).saturating_add(x.now.saturating_sub(x.response_time).max(0) as u64);
    let lifetime=number(&res,"s-maxage").or_else(||number(&res,"max-age")).or_else(|| {
        if let (Some(exp),Some(d))=(header(&x.response_headers,"expires").and_then(parse::parse_http_date),date) {Some(exp.saturating_sub(d).max(0) as u64)} else if let Some(d)=date { let lm=header(&x.response_headers,"last-modified").and_then(parse::parse_http_date); lm.map(|lm|((d-lm).max(0) as f64*c.heuristic_fraction).floor() as u64).map(|v|v.min(c.heuristic_max_age)) } else {None}
    }).unwrap_or(0);
    let mut decision="cache";
    if res.contains_key("no-store") { decision="bypass"; why.push("response no-store prohibits storage".into()); }
    else if req.contains_key("no-store") { decision="bypass"; why.push("request no-store prohibits storage".into()); }
    else if req.contains_key("no-cache") || res.contains_key("no-cache") { decision="revalidate"; why.push("no-cache requires validation before reuse".into()); }
    else if number(&req,"min-fresh").is_some_and(|n| current.saturating_add(n)>=lifetime) { decision="revalidate"; why.push("min-fresh requirement is not met".into()); }
    else if req.contains_key("max-age") && current > number(&req,"max-age").unwrap_or(0) { decision="revalidate"; why.push("request max-age is exceeded".into()); }
    else if current >= lifetime { decision="revalidate"; why.push("response is stale at the current age".into()); }
    else { why.push("response remains fresh".into()); }
    if decision=="revalidate" {
        let etag=header(&x.response_headers,"etag"); let lm=header(&x.response_headers,"last-modified");
        if let Some(v)=header(&x.request_headers,"if-none-match") { if etag==Some(v) || v.split(',').any(|t|Some(t.trim())==etag) {why.push("If-None-Match matches the stored ETag".into());} }
        else if let (Some(v),Some(stored))=(header(&x.request_headers,"if-modified-since"),lm) { if v==stored {why.push("If-Modified-Since matches Last-Modified".into());} }
    }
    Evaluation{decision,explanation:why,freshness_lifetime:lifetime,current_age:current}
}
