use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_HEADER_BYTES: usize = 16_384;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Input {
    #[serde(default)]
    pub context: CacheContext,
    #[serde(default)]
    pub request: Headers,
    #[serde(default)]
    pub response: Headers,
    #[serde(default)]
    pub now: Option<String>,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheContext {
    #[default]
    Private,
    Shared,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Headers(pub BTreeMap<String, String>);
impl Headers {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}
#[derive(Debug, Serialize)]
pub struct Decision {
    pub cacheable: bool,
    pub fresh: bool,
    pub decision: &'static str,
    pub current_age_seconds: u64,
    pub freshness_lifetime_seconds: u64,
    pub remaining_freshness_seconds: u64,
    pub validators: Vec<String>,
    pub diagnostics: Vec<String>,
}

#[derive(Default)]
struct Directives {
    values: BTreeMap<String, Option<String>>,
    invalid: Vec<String>,
}
fn parse_cc(raw: Option<&str>, origin: &str) -> Directives {
    let mut d = Directives::default();
    let Some(raw) = raw else { return d };
    if raw.len() > MAX_HEADER_BYTES {
        d.invalid.push(format!(
            "{origin} Cache-Control exceeds {} bytes",
            MAX_HEADER_BYTES
        ));
        return d;
    }
    for part in raw.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (n, v) = p
            .split_once('=')
            .map_or((p, None), |(a, b)| (a, Some(b.trim().trim_matches('"'))));
        let name = n.trim().to_ascii_lowercase();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            d.invalid
                .push(format!("invalid {origin} Cache-Control directive: {p}"));
            continue;
        }
        if d.values
            .insert(name.clone(), v.map(str::to_owned))
            .is_some()
        {
            d.invalid
                .push(format!("duplicate {origin} directive: {name}"));
        }
    }
    d
}
fn num(d: &Directives, k: &str) -> Option<u64> {
    d.values.get(k)?.as_deref()?.parse().ok()
}
fn date(s: Option<&str>) -> Option<i64> {
    s.and_then(|s| httpdate::parse_http_date(s).ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|x| x.as_secs() as i64)
}
pub fn evaluate(input: Input) -> Decision {
    let mut diagnostics = Vec::new();
    let req = parse_cc(input.request.get("cache-control"), "request");
    let res = parse_cc(input.response.get("cache-control"), "response");
    diagnostics.extend(req.invalid.clone());
    diagnostics.extend(res.invalid.clone());
    let mut cacheable = true;
    if res.values.contains_key("no-store") {
        cacheable = false;
        diagnostics.push("response no-store forbids storage".into());
    }
    if req.values.contains_key("no-store") {
        cacheable = false;
        diagnostics.push("request no-store forbids storage of this response".into());
    }
    let shared = matches!(input.context, CacheContext::Shared);
    if shared && (res.values.contains_key("private") || req.values.contains_key("private")) {
        cacheable = false;
        diagnostics.push("private directive forbids shared-cache storage".into());
    }
    let status = input
        .response
        .get(":status")
        .or_else(|| input.response.get("status"))
        .and_then(|s| s.parse::<u16>().ok());
    if status == Some(206)
        && !res.values.contains_key("public")
        && !res.values.contains_key("s-maxage")
    {
        cacheable = false;
        diagnostics.push("partial response is not explicitly cacheable".into());
    }
    let now = input
        .now
        .as_deref()
        .and_then(|s| date(Some(s)))
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64
        });
    let response_date = date(input.response.get("date"));
    if input.response.get("date").is_some() && response_date.is_none() {
        diagnostics.push("invalid Date field".into());
    }
    let expires = date(input.response.get("expires"));
    if input.response.get("expires").is_some() && expires.is_none() {
        diagnostics.push("invalid Expires field".into());
    }
    let age = input
        .response
        .get("age")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            if input.response.get("age").is_some() {
                diagnostics.push("invalid Age field; treating as zero".into());
            }
            0
        });
    let apparent = response_date.map(|d| (now - d).max(0) as u64).unwrap_or(0);
    let current_age = age.max(apparent);
    let lifetime = if shared {
        num(&res, "s-maxage").or_else(|| num(&res, "max-age"))
    } else {
        num(&res, "max-age")
    };
    let lifetime = lifetime
        .or_else(|| {
            expires
                .zip(response_date)
                .map(|(e, d)| (e - d).max(0) as u64)
        })
        .unwrap_or_else(|| {
            if expires.is_none() {
                diagnostics.push(
                    "no explicit freshness lifetime; heuristic freshness assumed unavailable"
                        .into(),
                );
            }
            0
        });
    let lifetime = if shared && res.values.contains_key("s-maxage") {
        num(&res, "s-maxage").unwrap_or(0)
    } else {
        lifetime
    };
    if req.values.contains_key("no-cache") || res.values.contains_key("no-cache") {
        diagnostics.push("no-cache requires validation before reuse".into());
    }
    let fresh = cacheable
        && current_age < lifetime
        && !req.values.contains_key("no-cache")
        && !res.values.contains_key("no-cache");
    let validators = [("ETag", "etag"), ("Last-Modified", "last-modified")]
        .into_iter()
        .filter_map(|(label, key)| {
            input
                .response
                .get(key)
                .filter(|v| v.len() <= MAX_HEADER_BYTES)
                .map(|_| label.to_owned())
        })
        .collect::<Vec<_>>();
    if !fresh && !validators.is_empty() {
        diagnostics.push(
            "stale response can be conditionally revalidated using available validators".into(),
        );
    }
    if shared && res.values.contains_key("no-cache") && res.values.contains_key("public") {
        diagnostics.push("public does not override no-cache validation requirement".into());
    }
    Decision {
        cacheable,
        fresh,
        decision: if !cacheable {
            "not_cacheable"
        } else if fresh {
            "serve_from_cache"
        } else if validators.is_empty() {
            "fetch_required"
        } else {
            "revalidate"
        },
        current_age_seconds: current_age,
        freshness_lifetime_seconds: lifetime,
        remaining_freshness_seconds: lifetime.saturating_sub(current_age),
        validators,
        diagnostics,
    }
}
