use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(transparent)]
pub struct Clock(pub u64);

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Directives {
    pub max_age: Option<u64>,
    pub s_maxage: Option<u64>,
    pub no_store: bool,
    pub no_cache: bool,
    pub private: bool,
    pub public: bool,
    pub must_revalidate: bool,
    pub proxy_revalidate: bool,
    pub max_stale: Option<u64>,
    pub min_fresh: Option<u64>,
}

impl Directives {
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut result = Self::default();
        for item in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (name, val) = item.split_once('=').map_or((item, None), |(a, b)| {
                (a.trim(), Some(b.trim().trim_matches('"')))
            });
            let number = || {
                val.ok_or_else(|| format!("directive {name} requires a value"))?
                    .parse::<u64>()
                    .map_err(|_| format!("invalid numeric value for {name}"))
            };
            match name.to_ascii_lowercase().as_str() {
                "max-age" => result.max_age = Some(number()?),
                "s-maxage" => result.s_maxage = Some(number()?),
                "max-stale" => {
                    result.max_stale = Some(match val {
                        Some(_) => number()?,
                        None => u64::MAX,
                    })
                }
                "min-fresh" => result.min_fresh = Some(number()?),
                "no-store" => result.no_store = true,
                "no-cache" => result.no_cache = true,
                "private" => result.private = true,
                "public" => result.public = true,
                "must-revalidate" => result.must_revalidate = true,
                "proxy-revalidate" => result.proxy_revalidate = true,
                _ => return Err(format!("unsupported cache directive {name}")),
            }
        }
        Ok(result)
    }
}

/// Parse HTTP Cache-Control fields, retaining only directives implemented by this model.
/// Unknown extension directives are ignored as required for forward compatibility.
pub fn parse_cache_control(value: &str) -> Result<Directives, String> {
    let filtered = value
        .split(',')
        .filter(|item| {
            let name = item.trim().split('=').next().unwrap_or_default().trim();
            matches!(
                name.to_ascii_lowercase().as_str(),
                "max-age"
                    | "s-maxage"
                    | "max-stale"
                    | "min-fresh"
                    | "no-store"
                    | "no-cache"
                    | "private"
                    | "public"
                    | "must-revalidate"
                    | "proxy-revalidate"
            )
        })
        .collect::<Vec<_>>();
    Directives::parse(&filtered.join(","))
}

pub fn parse_http_date(value: &str) -> Result<u64, String> {
    // Seconds since Unix epoch, using the IMF-fixdate form emitted by HTTP servers.
    let fields = value.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 6 || !fields[0].ends_with(',') || fields[5] != "GMT" {
        return Err("invalid HTTP-date".into());
    }
    let day = fields[1].parse::<i64>().map_err(|_| "invalid HTTP-date")?;
    let month = match fields[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return Err("invalid HTTP-date".into()),
    };
    let year = fields[3].parse::<i64>().map_err(|_| "invalid HTTP-date")?;
    let time = fields[4].split(':').collect::<Vec<_>>();
    if time.len() != 3 {
        return Err("invalid HTTP-date".into());
    }
    let hour = time[0].parse::<i64>().map_err(|_| "invalid HTTP-date")?;
    let minute = time[1].parse::<i64>().map_err(|_| "invalid HTTP-date")?;
    let second = time[2].parse::<i64>().map_err(|_| "invalid HTTP-date")?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return Err("invalid HTTP-date".into());
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let timestamp = days * 86400 + hour * 3600 + minute * 60 + second;
    u64::try_from(timestamp).map_err(|_| "HTTP-date predates Unix epoch".into())
}

#[derive(Clone, Debug, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Request {
    pub key: String,
    pub directives: Directives,
    pub authorization: bool,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Response {
    pub status: u16,
    pub directives: Directives,
    pub date: u64,
    pub age: u64,
    pub etag: Option<String>,
    pub last_modified: Option<u64>,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Fetch {
        at: Clock,
        request: Request,
        response: Box<Response>,
    },
    Invalidate {
        at: Clock,
        key: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Policy {
    #[serde(default = "default_limit")]
    pub max_events: usize,
    #[serde(default)]
    pub heuristic_freshness: bool,
    #[serde(default = "default_heuristic")]
    pub heuristic_fraction: u64,
    #[serde(default = "default_true")]
    pub serve_stale_on_error: bool,
    #[serde(default)]
    pub shared_cache: bool,
}
fn default_limit() -> usize {
    100_000
}
fn default_heuristic() -> u64 {
    10
}
fn default_true() -> bool {
    true
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            max_events: default_limit(),
            heuristic_freshness: false,
            heuristic_fraction: default_heuristic(),
            serve_stale_on_error: true,
            shared_cache: true,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CacheEntry {
    pub response: Response,
    pub stored_at: Clock,
    pub corrected_initial_age: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Miss,
    Hit,
    Revalidated,
    StaleServed,
    Bypassed,
    NotStored,
    Invalidated,
}

#[derive(Clone, Debug, Serialize)]
pub struct EventResult {
    pub index: usize,
    pub at: Clock,
    pub key: String,
    pub decision: Decision,
    pub current_age: Option<u64>,
    pub origin_request: bool,
    pub origin_bytes: u64,
    pub explanation: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Metrics {
    pub hits: u64,
    pub misses: u64,
    pub revalidations: u64,
    pub invalidations: u64,
    pub bypasses: u64,
    pub origin_requests: u64,
    pub origin_bytes: u64,
    pub bytes_saved: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Replay {
    pub events: Vec<EventResult>,
    pub metrics: Metrics,
}

fn lifetime(r: &Response, policy: &Policy) -> u64 {
    if policy.shared_cache {
        if let Some(v) = r.directives.s_maxage {
            return v;
        }
    }
    if let Some(v) = r.directives.max_age {
        return v;
    }
    if policy.heuristic_freshness {
        r.last_modified.map_or(0, |lm| {
            r.date.saturating_sub(lm) / policy.heuristic_fraction.max(1)
        })
    } else {
        0
    }
}
pub fn replay(events: &[Event], policy: Policy) -> Result<Replay, String> {
    if events.len() > policy.max_events {
        return Err(format!(
            "event limit exceeded: {} > {}",
            events.len(),
            policy.max_events
        ));
    }
    let mut cache: BTreeMap<String, CacheEntry> = BTreeMap::new();
    let mut output = Vec::with_capacity(events.len());
    let mut metrics = Metrics::default();
    let mut last_time = Clock(0);
    for (index, event) in events.iter().enumerate() {
        let result = match event {
            Event::Invalidate { at, key } => {
                if *at < last_time {
                    return Err("event timestamps must be nondecreasing".into());
                }
                last_time = *at;
                cache.remove(key);
                metrics.invalidations += 1;
                EventResult {
                    index,
                    at: *at,
                    key: key.clone(),
                    decision: Decision::Invalidated,
                    current_age: None,
                    origin_request: false,
                    origin_bytes: 0,
                    explanation: "explicit invalidation removed the cached entry".into(),
                }
            }
            Event::Fetch {
                at,
                request,
                response,
            } => {
                if *at < last_time {
                    return Err("event timestamps must be nondecreasing".into());
                }
                last_time = *at;
                let old = cache.get(&request.key).cloned();
                let age = old.as_ref().map(|e| {
                    e.corrected_initial_age
                        .saturating_add(at.0.saturating_sub(e.stored_at.0))
                });
                let response_reusable = !response.directives.no_store
                    && !(policy.shared_cache && response.directives.private)
                    && !(request.authorization
                        && !response.directives.public
                        && response.directives.s_maxage.is_none());
                let request_bypass = request.directives.no_store;
                let freshness = old.as_ref().zip(age).is_some_and(|(entry, current)| {
                    !request.directives.no_cache
                        && !entry.response.directives.no_cache
                        && current.saturating_add(request.directives.min_fresh.unwrap_or(0))
                            < lifetime(&entry.response, &policy)
                });
                if request_bypass {
                    metrics.bypasses += 1;
                    metrics.origin_requests += 1;
                    metrics.origin_bytes += response.bytes;
                    if !response_reusable {
                        cache.remove(&request.key);
                    }
                    EventResult {
                        index,
                        at: *at,
                        key: request.key.clone(),
                        decision: Decision::Bypassed,
                        current_age: age,
                        origin_request: true,
                        origin_bytes: response.bytes,
                        explanation: "request no-store directive bypassed cache lookup".into(),
                    }
                } else if freshness {
                    metrics.hits += 1;
                    metrics.bytes_saved += old.as_ref().map_or(0, |entry| entry.response.bytes);
                    EventResult {
                        index,
                        at: *at,
                        key: request.key.clone(),
                        decision: Decision::Hit,
                        current_age: age,
                        origin_request: false,
                        origin_bytes: 0,
                        explanation:
                            "cached response is fresh under its effective freshness lifetime".into(),
                    }
                } else {
                    let conditional = old.as_ref().is_some_and(|entry| {
                        request.if_none_match.as_ref().is_some_and(|tag| {
                            entry.response.etag.as_ref().is_some_and(|actual| {
                                tag == "*" || tag.split(',').any(|v| v.trim() == actual)
                            })
                        }) || request
                            .if_modified_since
                            .zip(entry.response.last_modified)
                            .is_some_and(|(since, modified)| modified <= since)
                    });
                    let is_304 = response.status == 304 && old.is_some() && conditional;
                    let origin_bytes = if response.status == 304 {
                        0
                    } else {
                        response.bytes
                    };
                    metrics.origin_requests += 1;
                    metrics.origin_bytes += origin_bytes;
                    let decision = if is_304 {
                        metrics.revalidations += 1;
                        Decision::Revalidated
                    } else if old.is_none() {
                        metrics.misses += 1;
                        Decision::Miss
                    } else if policy.serve_stale_on_error
                        && response.status >= 500
                        && old.as_ref().is_some_and(|entry| {
                            !entry.response.directives.must_revalidate
                                && !(policy.shared_cache
                                    && entry.response.directives.proxy_revalidate)
                        })
                    {
                        Decision::StaleServed
                    } else {
                        metrics.misses += 1;
                        Decision::Miss
                    };
                    if is_304 {
                        if let Some(entry) = cache.get_mut(&request.key) {
                            if response.directives != Directives::default() {
                                entry.response.directives = response.directives.clone();
                            }
                            if response.date != 0 {
                                entry.response.date = response.date;
                            }
                            entry.response.age = response.age;
                            entry.corrected_initial_age = response
                                .age
                                .saturating_add(at.0.saturating_sub(response.date));
                            entry.stored_at = *at;
                        }
                    } else if decision == Decision::StaleServed {
                        // The stale object remains available for the next simulated request.
                    } else if response_reusable
                        && (response.status == 200 || response.directives.public)
                    {
                        let initial_age = response.age.max(at.0.saturating_sub(response.date));
                        cache.insert(
                            request.key.clone(),
                            CacheEntry {
                                corrected_initial_age: initial_age,
                                stored_at: *at,
                                response: response.as_ref().clone(),
                            },
                        );
                    } else {
                        cache.remove(&request.key);
                    }
                    let explanation = if is_304 {
                        "conditional validator matched and origin returned 304; cached metadata was refreshed"
                    } else if conditional {
                        "conditional request did not receive a 304 response"
                    } else if old.is_none() {
                        "no cached representation was available"
                    } else if response.status >= 500 && decision == Decision::StaleServed {
                        "origin error allowed stale response because revalidation was not mandatory"
                    } else {
                        "cached representation was stale or request directives required validation"
                    };
                    EventResult {
                        index,
                        at: *at,
                        key: request.key.clone(),
                        decision,
                        current_age: age,
                        origin_request: true,
                        origin_bytes,
                        explanation: explanation.into(),
                    }
                }
            }
        };
        output.push(result);
    }
    Ok(Replay {
        events: output,
        metrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(status: u16, cc: &str, tag: Option<&str>, bytes: u64) -> Response {
        Response {
            status,
            directives: Directives::parse(cc).unwrap(),
            date: 0,
            age: 0,
            etag: tag.map(str::to_owned),
            last_modified: None,
            bytes,
        }
    }
    fn fetch(at: u64, req: Request, r: Response) -> Event {
        Event::Fetch {
            at: Clock(at),
            request: req,
            response: Box::new(r),
        }
    }
    fn request(key: &str) -> Request {
        Request {
            key: key.into(),
            ..Request::default()
        }
    }
    #[test]
    fn freshness_revalidation_and_age_are_accounted() {
        let mut conditional = request("/x");
        conditional.if_none_match = Some("\"v1\"".into());
        let result = replay(
            &[
                fetch(
                    0,
                    request("/x"),
                    response(200, "max-age=5", Some("\"v1\""), 12),
                ),
                fetch(2, request("/x"), response(200, "", None, 0)),
                fetch(8, conditional, response(304, "max-age=10", None, 0)),
            ],
            Policy::default(),
        )
        .unwrap();
        assert_eq!(
            result
                .events
                .iter()
                .map(|e| e.decision.clone())
                .collect::<Vec<_>>(),
            vec![Decision::Miss, Decision::Hit, Decision::Revalidated]
        );
        assert_eq!(result.events[1].current_age, Some(2));
        assert_eq!(result.metrics.origin_requests, 2);
        assert_eq!(result.metrics.bytes_saved, 12);
    }
    #[test]
    fn request_no_store_bypasses_and_response_no_store_is_not_cached() {
        let mut bypass = request("/x");
        bypass.directives.no_store = true;
        let result = replay(
            &[
                fetch(0, request("/x"), response(200, "max-age=90", None, 4)),
                fetch(1, bypass, response(200, "max-age=90", None, 4)),
                fetch(2, request("/x"), response(200, "no-store", None, 4)),
            ],
            Policy::default(),
        )
        .unwrap();
        assert_eq!(result.events[1].decision, Decision::Bypassed);
        assert_eq!(result.metrics.origin_requests, 2);
    }
    #[test]
    fn parses_http_cache_fields_and_dates() {
        assert_eq!(
            parse_cache_control("max-age=60, extension=ok, no-cache")
                .unwrap()
                .max_age,
            Some(60)
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap(),
            784111777
        );
        assert!(parse_cache_control("max-age=wat").is_err());
    }
}
