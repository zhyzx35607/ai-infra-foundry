//! Deterministic, offline evaluation of HTTP response cacheability and freshness.
use std::collections::BTreeMap;

pub mod parse;

#[derive(Clone, Debug)]
pub struct Config {
    pub heuristic_fraction: f64,
    pub heuristic_max_age: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            heuristic_fraction: 0.1,
            heuristic_max_age: 86_400,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Exchange {
    pub request_time: i64,
    pub response_time: i64,
    pub now: i64,
    pub request_headers: BTreeMap<String, String>,
    pub response_headers: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evaluation {
    pub decision: &'static str,
    pub explanation: Vec<String>,
    pub freshness_lifetime: u64,
    pub current_age: u64,
}
fn header<'a>(h: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}
fn directives(h: &BTreeMap<String, String>) -> parse::CacheControl {
    parse::parse_cache_control(
        h.iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
            .map(|(_, v)| v.as_str()),
    )
}
fn date_age(x: &Exchange, response_date: Option<i64>) -> u64 {
    let age_value = header(&x.response_headers, "age")
        .and_then(parse::parse_delta_seconds)
        .unwrap_or(0);
    let apparent_age = response_date
        .map(|date| x.response_time.saturating_sub(date).max(0) as u64)
        .unwrap_or(0);
    let response_delay = x.response_time.saturating_sub(x.request_time).max(0) as u64;
    let corrected_received_age = response_delay.saturating_add(age_value);
    apparent_age
        .max(corrected_received_age)
        .saturating_add(x.now.saturating_sub(x.response_time).max(0) as u64)
}
pub fn evaluate(x: &Exchange, c: &Config) -> Evaluation {
    let req = directives(&x.request_headers);
    let res = directives(&x.response_headers);
    let mut why = Vec::new();
    let date = header(&x.response_headers, "date").and_then(parse::parse_http_date);
    let current = date_age(x, date);
    let explicit = res.seconds("s-maxage").or_else(|| res.seconds("max-age"));
    let lifetime = explicit
        .or_else(|| {
            if let (Some(exp), Some(date)) = (
                header(&x.response_headers, "expires").and_then(parse::parse_http_date),
                date,
            ) {
                Some(exp.saturating_sub(date).max(0) as u64)
            } else if let (Some(d), Some(lm)) = (
                date,
                header(&x.response_headers, "last-modified").and_then(parse::parse_http_date),
            ) {
                let fraction = if c.heuristic_fraction.is_finite() {
                    c.heuristic_fraction.max(0.0)
                } else {
                    0.0
                };
                Some((((d - lm).max(0) as f64 * fraction).floor() as u64).min(c.heuristic_max_age))
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut decision = "cache";
    if res.contains("no-store") {
        decision = "bypass";
        why.push("response no-store prohibits storage".into());
    } else if req.contains("no-store") {
        decision = "bypass";
        why.push("request no-store prohibits storage".into());
    } else if req.contains("no-cache")
        || res.contains("no-cache")
        || res.contains("must-revalidate")
    {
        decision = "revalidate";
        why.push("cache directives require validation before reuse".into());
    } else if req
        .seconds("min-fresh")
        .is_some_and(|n| current.saturating_add(n) >= lifetime)
    {
        decision = "revalidate";
        why.push("min-fresh requirement is not met".into());
    } else if req.seconds("max-age").is_some_and(|n| current > n) {
        decision = "revalidate";
        why.push("request max-age is exceeded".into());
    } else if current >= lifetime {
        decision = "revalidate";
        why.push("response is stale at the current age".into());
    } else {
        why.push("response remains fresh".into());
    }
    if decision == "revalidate" {
        let etag = header(&x.response_headers, "etag").and_then(parse::parse_etag);
        let lm = header(&x.response_headers, "last-modified");
        if let Some(v) = header(&x.request_headers, "if-none-match") {
            if etag
                .as_deref()
                .is_some_and(|tag| v.split(',').any(|t| t.trim() == tag))
            {
                why.push("If-None-Match matches the stored ETag".into());
            }
        } else if let (Some(v), Some(stored)) =
            (header(&x.request_headers, "if-modified-since"), lm)
        {
            if v == stored {
                why.push("If-Modified-Since matches Last-Modified".into());
            }
        }
    }
    Evaluation {
        decision,
        explanation: why,
        freshness_lifetime: lifetime,
        current_age: current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(
        response_headers: &[(&str, &str)],
        request_headers: &[(&str, &str)],
        now: i64,
    ) -> Exchange {
        Exchange {
            request_time: 100,
            response_time: 102,
            now,
            request_headers: request_headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            response_headers: response_headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn corrected_age_and_shared_max_age_precedence() {
        let x = exchange(
            &[
                ("Cache-Control", "max-age=100, s-maxage=30"),
                ("Age", "5"),
                ("Date", "Thu, 01 Jan 1970 00:01:42 GMT"),
            ],
            &[],
            112,
        );
        let result = evaluate(&x, &Config::default());
        assert_eq!((result.freshness_lifetime, result.current_age), (30, 17));
        assert_eq!(result.decision, "cache");
    }

    #[test]
    fn heuristic_is_capped_and_no_store_bypasses() {
        let x = exchange(
            &[
                ("Date", "Thu, 01 Jan 1970 00:03:20 GMT"),
                ("Last-Modified", "Thu, 01 Jan 1970 00:00:00 GMT"),
                ("Cache-Control", "no-store"),
            ],
            &[],
            201,
        );
        let result = evaluate(
            &x,
            &Config {
                heuristic_fraction: 0.5,
                heuristic_max_age: 40,
            },
        );
        assert_eq!(result.freshness_lifetime, 40);
        assert_eq!(result.decision, "bypass");
        assert!(result.explanation[0].contains("no-store"));
    }

    #[test]
    fn stale_response_explains_matching_validator() {
        let x = exchange(
            &[("Cache-Control", "max-age=1"), ("ETag", "W/\"v1\"")],
            &[("If-None-Match", "W/\"v1\"")],
            105,
        );
        let result = evaluate(&x, &Config::default());
        assert_eq!(result.decision, "revalidate");
        assert!(result
            .explanation
            .iter()
            .any(|line| line.contains("matches the stored ETag")));
    }
}
