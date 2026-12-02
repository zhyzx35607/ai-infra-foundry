use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(transparent)]
pub struct Clock(pub u64);

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub key: String,
    #[serde(default)]
    pub directives: Directives,
    #[serde(default)]
    pub authorization: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Response {
    pub status: u16,
    #[serde(default)]
    pub directives: Directives,
    #[serde(default)]
    pub date: u64,
    #[serde(default)]
    pub age: u64,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<u64>,
    #[serde(default)]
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
    Invalidated,
    NotStored,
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
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Metrics {
    pub hits: u64,
    pub misses: u64,
    pub revalidations: u64,
    pub invalidations: u64,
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
    if let Some(v) = r.directives.s_maxage {
        return v;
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
        let (at, key, decision, age, origin, bytes) = match event {
            Event::Invalidate { at, key } => {
                if *at < last_time {
                    return Err("event timestamps must be nondecreasing".into());
                }
                last_time = *at;
                cache.remove(key);
                metrics.invalidations += 1;
                (*at, key.clone(), Decision::Invalidated, None, false, 0)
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
                let req = &request.directives;
                let reusable = !response.directives.no_store
                    && !response.directives.private
                    && !(request.authorization
                        && !response.directives.public
                        && response.directives.s_maxage.is_none());
                let is_fresh = old.as_ref().zip(age).is_some_and(|(e, a)| {
                    !req.no_cache
                        && !e.response.directives.no_cache
                        && a.saturating_add(req.min_fresh.unwrap_or(0))
                            < lifetime(&e.response, &policy)
                });
                if is_fresh {
                    metrics.hits += 1;
                    metrics.bytes_saved += old.as_ref().map_or(0, |e| e.response.bytes);
                    (*at, request.key.clone(), Decision::Hit, age, false, 0)
                } else {
                    let is_304 = response.status == 304 && old.is_some();
                    let origin_bytes = if is_304 { 0 } else { response.bytes };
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
                        && old.as_ref().is_some_and(|e| {
                            !e.response.directives.must_revalidate
                                && !e.response.directives.proxy_revalidate
                        })
                    {
                        Decision::StaleServed
                    } else {
                        Decision::Miss
                    };
                    if reusable
                        && response.status != 304
                        && (response.status == 200 || response.directives.public)
                    {
                        cache.insert(
                            request.key.clone(),
                            CacheEntry {
                                corrected_initial_age: response
                                    .age
                                    .saturating_add(at.0.saturating_sub(response.date)),
                                stored_at: *at,
                                response: response.as_ref().clone(),
                            },
                        );
                    } else if !reusable {
                        cache.remove(&request.key);
                    }
                    (*at, request.key.clone(), decision, age, true, origin_bytes)
                }
            }
        };
        output.push(EventResult {
            index,
            at,
            key,
            decision,
            current_age: age,
            origin_request: origin,
            origin_bytes: bytes,
        });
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
    fn fetch(at: u64, r: Response) -> Event {
        Event::Fetch {
            at: Clock(at),
            request: Request {
                key: "/x".into(),
                directives: Directives::default(),
                authorization: false,
            },
            response: Box::new(r),
        }
    }
    #[test]
    fn fresh_hit_and_conditional_revalidation_are_accounted() {
        let replayed = replay(
            &[
                fetch(0, response(200, "max-age=5", Some("v1"), 12)),
                fetch(2, response(200, "", None, 0)),
                fetch(8, response(304, "max-age=10", None, 0)),
            ],
            Policy::default(),
        )
        .unwrap();
        assert_eq!(
            replayed
                .events
                .iter()
                .map(|e| e.decision.clone())
                .collect::<Vec<_>>(),
            vec![Decision::Miss, Decision::Hit, Decision::Revalidated]
        );
        assert_eq!(replayed.metrics.origin_requests, 2);
        assert_eq!(replayed.metrics.bytes_saved, 12);
    }
    #[test]
    fn no_store_response_is_never_reused() {
        let replayed = replay(
            &[
                fetch(0, response(200, "no-store, max-age=100", None, 4)),
                fetch(1, response(200, "no-store", None, 4)),
            ],
            Policy::default(),
        )
        .unwrap();
        assert_eq!(replayed.metrics.origin_requests, 2);
        assert_eq!(replayed.metrics.hits, 0);
    }
}
