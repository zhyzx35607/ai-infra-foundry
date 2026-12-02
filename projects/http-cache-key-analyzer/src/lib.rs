use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_HEADERS: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trace {
    pub id: Option<String>,
    pub request: Request,
    pub response: Response,
    #[serde(default)]
    pub age_seconds: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub uri: String,
    #[serde(default)]
    pub headers: Vec<Header>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub status: u16,
    #[serde(default)]
    pub headers: Vec<Header>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub line: usize,
    pub id: Option<String>,
    pub cacheable: bool,
    pub fresh: bool,
    pub freshness_lifetime: u64,
    pub current_age: u64,
    pub vary: Vec<String>,
    pub key: Vec<String>,
    pub explanation: Vec<String>,
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub records: Vec<Finding>,
    pub key_cardinality: usize,
    pub groups: BTreeMap<String, Vec<usize>>,
    pub vary_findings: Vec<String>,
    pub diagnostics: Vec<String>,
}

fn headers(input: &[Header]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for h in input {
        map.entry(h.name.trim().to_ascii_lowercase()).or_default().push(h.value.trim().to_string());
    }
    map
}
fn values(h: &BTreeMap<String, Vec<String>>, name: &str) -> Vec<String> {
    h.get(name).cloned().unwrap_or_default()
}
fn directives(h: &BTreeMap<String, Vec<String>>, name: &str) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    for field in values(h, name) {
        for item in field.split(',') {
            let mut parts = item.trim().splitn(2, '=');
            let key = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
            if !key.is_empty() { out.insert(key, parts.next().map(|v| v.trim().trim_matches('"').to_string())); }
        }
    }
    out
}
fn numeric(d: &BTreeMap<String, Option<String>>, key: &str) -> Option<u64> {
    d.get(key)?.as_ref()?.parse().ok()
}
fn request_value(h: &BTreeMap<String, Vec<String>>, name: &str) -> String {
    // Preserve duplicate values and their order; absent and present-empty remain distinct.
    match h.get(name) { Some(v) => format!("present:{}", v.join("\u{1f}")), None => "absent".into() }
}
fn analyze(trace: Trace, line: usize, diagnostics: Vec<String>) -> Finding {
    let req = headers(&trace.request.headers);
    let res = headers(&trace.response.headers);
    let cc = directives(&res, "cache-control");
    let reqcc = directives(&req, "cache-control");
    let mut explanation = Vec::new();
    let mut cacheable = true;
    if trace.request.method.eq_ignore_ascii_case("GET") || trace.request.method.eq_ignore_ascii_case("HEAD") {
        explanation.push("method is cacheable by default".into());
    } else if cc.contains_key("public") {
        explanation.push("non-GET/HEAD response explicitly marked public".into());
    } else { cacheable = false; explanation.push("method is not GET or HEAD and response is not public".into()); }
    if trace.response.status == 206 && !cc.contains_key("public") { cacheable = false; explanation.push("partial response is not explicitly public".into()); }
    if cc.contains_key("no-store") { cacheable = false; explanation.push("response no-store forbids storage".into()); }
    if reqcc.contains_key("no-store") { cacheable = false; explanation.push("request no-store forbids storage".into()); }
    if cc.contains_key("private") { cacheable = false; explanation.push("private response is not shared-cacheable".into()); }
    if req.contains_key("authorization") && !cc.contains_key("public") && !cc.contains_key("s-maxage") && !cc.contains_key("must-revalidate") {
        cacheable = false; explanation.push("authorization requires public, s-maxage, or must-revalidate for shared caching".into());
    }
    let age_header = values(&res, "age").last().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let lifetime = numeric(&cc, "s-maxage").or_else(|| numeric(&cc, "max-age")).unwrap_or(0);
    let current_age = trace.age_seconds.max(age_header);
    let fresh = cacheable && !cc.contains_key("no-cache") && !reqcc.contains_key("no-cache") && lifetime > current_age;
    if cc.contains_key("no-cache") || reqcc.contains_key("no-cache") { explanation.push("no-cache requires validation before reuse".into()); }
    explanation.push(format!("freshness lifetime {lifetime}s; current age {current_age}s"));
    let mut vary = Vec::new();
    for raw in values(&res, "vary") { for name in raw.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) { if !vary.contains(&name) { vary.push(name); } } }
    let mut key = vec![format!("{} {}", trace.request.method.to_ascii_uppercase(), trace.request.uri)];
    for name in &vary { key.push(format!("{name}={}", request_value(&req, name))); }
    Finding { line, id: trace.id, cacheable, fresh, freshness_lifetime: lifetime, current_age, vary, key, explanation, diagnostics }
}

pub fn analyze_jsonl(input: &str) -> Report {
    let mut records = Vec::new(); let mut diagnostics = Vec::new();
    for (idx, raw) in input.lines().enumerate() {
        let line = idx + 1;
        if raw.trim().is_empty() { continue; }
        let mut issue = Vec::new();
        if raw.len() > MAX_LINE_BYTES { issue.push(format!("line exceeds {MAX_LINE_BYTES} byte limit")); }
        match serde_json::from_str::<Trace>(raw) {
            Ok(t) => {
                let nheaders = t.request.headers.len() + t.response.headers.len();
                if nheaders > MAX_HEADERS { issue.push(format!("header count {nheaders} exceeds limit {MAX_HEADERS}")); }
                for h in t.request.headers.iter().chain(t.response.headers.iter()) {
                    if h.name.is_empty() || !h.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) { issue.push(format!("invalid header name {:?}", h.name)); }
                    if h.value.contains('\r') || h.value.contains('\n') { issue.push(format!("header {} contains a line break", h.name)); }
                }
                let is_invalid = !issue.is_empty();
                let mut finding = analyze(t, line, issue);
                if is_invalid { finding.cacheable = false; finding.fresh = false; finding.explanation.push("record rejected due to bounded-input validation".into()); }
                records.push(finding);
            }
            Err(e) => { let msg = format!("line {line}: malformed record: {e}"); diagnostics.push(msg); }
        }
    }
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for f in &records { if f.cacheable { groups.entry(f.key.join("\u{1e}")).or_default().push(f.line); } }
    let mut vary_findings = Vec::new();
    let union: BTreeSet<String> = records.iter().flat_map(|f| f.vary.iter().cloned()).collect();
    for name in union {
        let cardinality = records.iter().filter(|f| f.cacheable && f.vary.contains(&name)).map(|f| f.key.iter().find(|x| x.starts_with(&format!("{name}="))).cloned().unwrap_or_default()).collect::<BTreeSet<_>>().len();
        if name == "*" { vary_findings.push("Vary: * prevents reuse across requests".into()); }
        else if cardinality > 1 { vary_findings.push(format!("Vary dimension {name} creates {cardinality} observed values")); }
    }
    Report { key_cardinality: groups.len(), groups, records, vary_findings, diagnostics }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn case_insensitive_duplicates_vary_and_malformed_diagnostics() {
        let input = r#"{"id":"a","request":{"method":"GET","uri":"/x","headers":[{"name":"Accept-Language","value":"en"},{"name":"accept-language","value":"fr"}]},"response":{"status":200,"headers":[{"name":"CACHE-Control","value":"max-age=30"},{"name":"Vary","value":"Accept-Language"}]}}
{bad json"#;
        let r = analyze_jsonl(input);
        assert_eq!(r.records[0].key[1], "accept-language=present:en\u{1f}fr");
        assert!(r.records[0].fresh);
        assert_eq!(r.key_cardinality, 1);
        assert_eq!(r.diagnostics.len(), 1);
    }
    #[test]
    fn authorization_and_no_store_are_not_shareable() {
        let t = Trace { id: None, request: Request { method:"GET".into(), uri:"/".into(), headers:vec![Header{name:"Authorization".into(),value:"secret".into()}]}, response: Response{status:200,headers:vec![Header{name:"Cache-Control".into(),value:"max-age=10".into()}]}, age_seconds:0 };
        assert!(!analyze(t,1,vec![]).cacheable);
    }
}
