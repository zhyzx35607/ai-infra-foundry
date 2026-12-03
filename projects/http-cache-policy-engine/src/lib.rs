//! Deterministic, offline evaluation of HTTP response cacheability and freshness.
use std::collections::BTreeMap;

pub mod parse;

#[derive(Clone, Debug)]
pub struct Config {
    /// Fraction of the time since Last-Modified used for heuristic freshness.
    pub heuristic_fraction: f64,
    pub heuristic_max_age: u64,
    /// Whether this evaluator is acting as a shared cache (proxy/CDN).
    pub shared_cache: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            heuristic_fraction: 0.1,
            heuristic_max_age: 86_400,
            shared_cache: true,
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
pub struct ConditionalRequest {
    pub header: &'static str,
    pub value: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evaluation {
    /// Stable action name: fresh_hit, stale_hit, conditional_request, origin_fetch, or bypass.
    pub decision: &'static str,
    /// Stable machine-readable cause for the selected action.
    pub reason_code: &'static str,
    pub explanation: Vec<String>,
    pub freshness_lifetime: u64,
    pub current_age: u64,
    /// Present when a validator can be sent to origin for revalidation.
    pub conditional_request: Option<ConditionalRequest>,
    /// Bounded parser diagnostics for malformed or oversized relevant headers.
    pub diagnostics: Vec<parse::Diagnostic>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevalidationOutcome {
    NotModified,
    Modified,
    Failure,
}

/// Result of applying an origin status to a pending conditional request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevalidationEvaluation {
    pub outcome: RevalidationOutcome,
    /// `fresh_hit`, `stale_hit`, or `origin_fetch` after the origin response.
    pub decision: &'static str,
    /// Stable machine-readable result code.
    pub reason_code: &'static str,
    pub explanation: String,
    pub stale_served: bool,
}

/// Classify an origin response to a conditional request.
pub fn revalidation_outcome(status: u16) -> RevalidationOutcome {
    match status {
        304 => RevalidationOutcome::NotModified,
        200..=499 => RevalidationOutcome::Modified,
        _ => RevalidationOutcome::Failure,
    }
}

/// Resolve a completed conditional request, including bounded `stale-if-error`
/// fallback. The exchange must describe the cached response that was validated.
pub fn evaluate_revalidation(
    exchange: &Exchange,
    config: &Config,
    status: u16,
) -> RevalidationEvaluation {
    match revalidation_outcome(status) {
        RevalidationOutcome::NotModified => RevalidationEvaluation {
            outcome: RevalidationOutcome::NotModified,
            decision: "fresh_hit",
            reason_code: "revalidated_not_modified",
            explanation: "origin returned 304; the stored representation remains reusable".into(),
            stale_served: false,
        },
        RevalidationOutcome::Modified => RevalidationEvaluation {
            outcome: RevalidationOutcome::Modified,
            decision: "origin_fetch",
            reason_code: "revalidation_modified",
            explanation: "origin returned a replacement representation".into(),
            stale_served: false,
        },
        RevalidationOutcome::Failure => {
            if (500..=599).contains(&status) && stale_if_error_permits(exchange, config) {
                RevalidationEvaluation {
                    outcome: RevalidationOutcome::Failure,
                    decision: "stale_hit",
                    reason_code: "stale_if_error",
                    explanation:
                        "origin revalidation failed; stale-if-error permits the stored response"
                            .into(),
                    stale_served: true,
                }
            } else {
                RevalidationEvaluation {
                    outcome: RevalidationOutcome::Failure,
                    decision: "origin_fetch",
                    reason_code: "revalidation_failed",
                    explanation: "origin revalidation failed and stale reuse is not permitted"
                        .into(),
                    stale_served: false,
                }
            }
        }
    }
}

fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}
fn directives(headers: &BTreeMap<String, String>) -> parse::CacheControl {
    parse::parse_cache_control(
        headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("cache-control"))
            .map(|(_, value)| value.as_str()),
    )
}

/// Convert a positive signed-time difference to a bounded age without overflowing i64.
fn elapsed(later: i64, earlier: i64) -> u64 {
    (i128::from(later) - i128::from(earlier))
        .max(0)
        .min(i128::from(u64::MAX)) as u64
}

/// RFC corrected initial age plus resident time. Every operation saturates at u64::MAX.
fn current_age(exchange: &Exchange, date: Option<i64>) -> u64 {
    let age_value = header(&exchange.response_headers, "age")
        .and_then(parse::parse_delta_seconds)
        .unwrap_or(0);
    let apparent_age = date.map_or(0, |date| elapsed(exchange.response_time, date));
    let response_delay = elapsed(exchange.response_time, exchange.request_time);
    let corrected_received_age = apparent_age.max(response_delay.saturating_add(age_value));
    corrected_received_age.saturating_add(elapsed(exchange.now, exchange.response_time))
}

fn stale_if_error_permits(exchange: &Exchange, config: &Config) -> bool {
    let request = directives(&exchange.request_headers);
    let response = directives(&exchange.response_headers);
    if request.contains("no-store")
        || request.contains("no-cache")
        || response.contains("no-store")
        || response.contains("no-cache")
        || (config.shared_cache && response.contains("private"))
    {
        return false;
    }
    let Some(allowance) = response.seconds("stale-if-error") else {
        return false;
    };
    let date = header(&exchange.response_headers, "date").and_then(parse::parse_http_date);
    let age = current_age(exchange, date);
    let lifetime = freshness_lifetime(exchange, config, &response);
    if request
        .seconds("max-age")
        .is_some_and(|max_age| age > max_age)
        || request
            .seconds("min-fresh")
            .is_some_and(|min_fresh| age.saturating_add(min_fresh) > lifetime)
    {
        return false;
    }
    age >= lifetime && age.saturating_sub(lifetime) <= allowance
}

fn freshness_lifetime(exchange: &Exchange, config: &Config, response: &parse::CacheControl) -> u64 {
    // s-maxage only constrains shared caches. A valid s-maxage takes precedence over max-age.
    let explicit = if config.shared_cache {
        response
            .seconds("s-maxage")
            .or_else(|| response.seconds("max-age"))
    } else {
        response.seconds("max-age")
    };
    if let Some(lifetime) = explicit {
        return lifetime;
    }

    let date = header(&exchange.response_headers, "date")
        .and_then(parse::parse_http_date)
        .unwrap_or(exchange.response_time);
    if let Some(expires) =
        header(&exchange.response_headers, "expires").and_then(parse::parse_http_date)
    {
        return elapsed(expires, date);
    }
    if let Some(last_modified) =
        header(&exchange.response_headers, "last-modified").and_then(parse::parse_http_date)
    {
        let fraction = if config.heuristic_fraction.is_finite() {
            config.heuristic_fraction.max(0.0)
        } else {
            0.0
        };
        let estimate = (elapsed(date, last_modified) as f64 * fraction).floor();
        return if estimate.is_finite() {
            (estimate.max(0.0).min(u64::MAX as f64) as u64).min(config.heuristic_max_age)
        } else {
            config.heuristic_max_age
        };
    }
    0
}

fn validator(exchange: &Exchange) -> Option<ConditionalRequest> {
    if let Some(tag) = header(&exchange.response_headers, "etag").and_then(parse::parse_etag) {
        return Some(ConditionalRequest {
            header: "If-None-Match",
            value: tag,
        });
    }
    header(&exchange.response_headers, "last-modified")
        .and_then(parse::parse_http_date)
        .and_then(|_| header(&exchange.response_headers, "last-modified"))
        .map(|value| ConditionalRequest {
            header: "If-Modified-Since",
            value: value.to_owned(),
        })
}

fn evaluation(
    decision: &'static str,
    reason_code: &'static str,
    explanation: impl Into<String>,
    freshness_lifetime: u64,
    current_age: u64,
    conditional_request: Option<ConditionalRequest>,
) -> Evaluation {
    Evaluation {
        decision,
        reason_code,
        explanation: vec![explanation.into()],
        freshness_lifetime,
        current_age,
        conditional_request,
        diagnostics: Vec::new(),
    }
}

/// Evaluate whether a stored response can satisfy this request and, if stale, how to revalidate.
fn evaluate_core(exchange: &Exchange, config: &Config) -> Evaluation {
    let request = directives(&exchange.request_headers);
    let response = directives(&exchange.response_headers);
    let date = header(&exchange.response_headers, "date").and_then(parse::parse_http_date);
    let age = current_age(exchange, date);
    let lifetime = freshness_lifetime(exchange, config, &response);

    if response.contains("no-store") {
        return evaluation(
            "bypass",
            "response_no_store",
            "response no-store prohibits storage",
            lifetime,
            age,
            None,
        );
    }
    if request.contains("no-store") {
        return evaluation(
            "bypass",
            "request_no_store",
            "request no-store prohibits storage",
            lifetime,
            age,
            None,
        );
    }
    if config.shared_cache && response.contains("private") {
        return evaluation(
            "bypass",
            "private_shared_cache",
            "private response cannot be stored by a shared cache",
            lifetime,
            age,
            None,
        );
    }

    let age_limit_failed = request.seconds("max-age").is_some_and(|limit| age > limit);
    let min_fresh_failed = request
        .seconds("min-fresh")
        .is_some_and(|required| age.saturating_add(required) > lifetime);
    let fresh = age < lifetime;
    let explicitly_requires_validation =
        request.contains("no-cache") || response.contains("no-cache");

    if fresh && !explicitly_requires_validation && !age_limit_failed && !min_fresh_failed {
        return evaluation(
            "fresh_hit",
            "fresh",
            "response remains fresh and satisfies request constraints",
            lifetime,
            age,
            None,
        );
    }

    let stale_by = age.saturating_sub(lifetime);
    let must_revalidate = response.contains("must-revalidate")
        || (config.shared_cache
            && (response.contains("proxy-revalidate") || response.contains("s-maxage")));
    if !fresh
        && !explicitly_requires_validation
        && !age_limit_failed
        && !min_fresh_failed
        && !must_revalidate
    {
        if let Some(max_stale) = request.directives.get("max-stale") {
            let allowed = match max_stale.as_deref() {
                None => true,
                Some(value) => {
                    parse::parse_delta_seconds(value).is_some_and(|limit| stale_by <= limit)
                }
            };
            if allowed {
                return evaluation(
                    "stale_hit",
                    "request_max_stale",
                    "request max-stale permits serving the stale response",
                    lifetime,
                    age,
                    None,
                );
            }
        }
    }

    let reason_code = if explicitly_requires_validation {
        if request.contains("no-cache") {
            "request_no_cache"
        } else {
            "response_no_cache"
        }
    } else if min_fresh_failed {
        "min_fresh_unsatisfied"
    } else if age_limit_failed {
        "request_max_age_exceeded"
    } else if must_revalidate {
        "must_revalidate_stale"
    } else {
        "response_stale"
    };
    let explanation = match reason_code {
        "request_no_cache" => "request no-cache requires validation before reuse",
        "response_no_cache" => "response no-cache requires validation before reuse",
        "min_fresh_unsatisfied" => "min-fresh requirement is not met",
        "request_max_age_exceeded" => "request max-age is exceeded",
        "must_revalidate_stale" => "stale response cannot be reused without successful validation",
        _ => "response is stale at the current age",
    };
    if let Some(conditional) = validator(exchange) {
        return evaluation(
            "conditional_request",
            reason_code,
            explanation,
            lifetime,
            age,
            Some(conditional),
        );
    }
    evaluation(
        "origin_fetch",
        reason_code,
        format!("{explanation}; no valid ETag or Last-Modified validator is available"),
        lifetime,
        age,
        None,
    )
}

/// Evaluate policy and attach bounded diagnostics for malformed relevant metadata.
pub fn evaluate(exchange: &Exchange, config: &Config) -> Evaluation {
    let mut result = evaluate_core(exchange, config);
    let request = directives(&exchange.request_headers);
    let response = directives(&exchange.response_headers);
    if request.contains("only-if-cached") && !matches!(result.decision, "fresh_hit" | "stale_hit") {
        result.decision = "cache_miss";
        result.reason_code = "only_if_cached_miss";
        result.explanation = vec![
            "only-if-cached prevents an origin request and no reusable response is available"
                .into(),
        ];
        result.conditional_request = None;
    }
    result.diagnostics.extend(request.diagnostics);
    result.diagnostics.extend(response.diagnostics);
    for (field, value, parser) in [
        ("date", header(&exchange.response_headers, "date"), true),
        (
            "expires",
            header(&exchange.response_headers, "expires"),
            true,
        ),
        (
            "last-modified",
            header(&exchange.response_headers, "last-modified"),
            true,
        ),
    ] {
        if let Some(value) = value {
            if parser {
                if let Err(error) = parse::parse_http_date_field(field, value) {
                    result.diagnostics.push(error);
                }
            }
        }
    }
    if let Some(value) = header(&exchange.response_headers, "age") {
        if let Err(error) = parse::parse_age(value) {
            result.diagnostics.push(error);
        }
    }
    if let Some(value) = header(&exchange.response_headers, "etag") {
        if let Err(error) = parse::parse_etag_field(value) {
            result.diagnostics.push(error);
        }
    }
    result.diagnostics.truncate(32);
    result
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
    fn corrected_age_and_shared_cache_precedence() {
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
        assert_eq!(
            (result.decision, result.reason_code),
            ("fresh_hit", "fresh")
        );
        let private = evaluate(
            &x,
            &Config {
                shared_cache: false,
                ..Config::default()
            },
        );
        assert_eq!(private.freshness_lifetime, 100);
    }

    #[test]
    fn expires_and_bounded_last_modified_heuristic_supply_freshness_lifetimes() {
        let expires = exchange(
            &[
                ("Date", "Thu, 01 Jan 1970 00:01:40 GMT"),
                ("Expires", "Thu, 01 Jan 1970 00:01:50 GMT"),
            ],
            &[],
            105,
        );
        let result = evaluate(&expires, &Config::default());
        assert_eq!(result.freshness_lifetime, 10);
        assert_eq!(result.current_age, 5);
        assert_eq!(result.decision, "fresh_hit");

        let heuristic = exchange(
            &[("Last-Modified", "Thu, 01 Jan 1970 00:00:00 GMT")],
            &[],
            105,
        );
        let capped = evaluate(
            &heuristic,
            &Config {
                heuristic_fraction: 0.5,
                heuristic_max_age: 4,
                shared_cache: true,
            },
        );
        assert_eq!(capped.freshness_lifetime, 4);
        assert_eq!(capped.decision, "conditional_request");
        assert_eq!(
            capped.conditional_request.unwrap().header,
            "If-Modified-Since"
        );
    }

    #[test]
    fn request_constraints_and_must_revalidate_are_applied_only_when_needed() {
        let fresh = exchange(
            &[("Cache-Control", "max-age=100, must-revalidate")],
            &[],
            103,
        );
        assert_eq!(evaluate(&fresh, &Config::default()).decision, "fresh_hit");
        let constrained = exchange(
            &[("Cache-Control", "max-age=100")],
            &[("Cache-Control", "min-fresh=5")],
            199,
        );
        assert_eq!(
            evaluate(&constrained, &Config::default()).reason_code,
            "min_fresh_unsatisfied"
        );
        let stale = exchange(
            &[
                ("Cache-Control", "max-age=1, must-revalidate"),
                ("ETag", "\"stored\""),
            ],
            &[("Cache-Control", "max-stale=60")],
            105,
        );
        let result = evaluate(&stale, &Config::default());
        assert_eq!(result.decision, "conditional_request");
        assert_eq!(result.reason_code, "must_revalidate_stale");
    }

    #[test]
    fn stale_request_uses_validators_and_max_stale_is_bounded() {
        let stale = exchange(
            &[("Cache-Control", "max-age=1"), ("ETag", "W/\"v1\"")],
            &[],
            105,
        );
        let result = evaluate(&stale, &Config::default());
        assert_eq!(result.decision, "conditional_request");
        assert_eq!(result.conditional_request.unwrap().header, "If-None-Match");
        let permitted = exchange(
            &[("Cache-Control", "max-age=1")],
            &[("Cache-Control", "max-stale=5")],
            105,
        );
        assert_eq!(
            evaluate(&permitted, &Config::default()).reason_code,
            "request_max_stale"
        );
    }

    #[test]
    fn age_arithmetic_saturates_at_signed_time_boundaries() {
        let mut x = exchange(
            &[("Cache-Control", "max-age=18446744073709551615")],
            &[],
            i64::MAX,
        );
        x.request_time = i64::MIN;
        x.response_time = i64::MAX;
        x.now = i64::MAX;
        let result = evaluate(&x, &Config::default());
        assert_eq!(result.current_age, u64::MAX);
        assert_eq!(result.decision, "origin_fetch");
        assert_eq!(revalidation_outcome(304), RevalidationOutcome::NotModified);
        assert_eq!(revalidation_outcome(404), RevalidationOutcome::Modified);
        assert_eq!(revalidation_outcome(503), RevalidationOutcome::Failure);
    }

    #[test]
    fn min_fresh_accepts_exact_remaining_lifetime_and_s_maxage_requires_revalidation() {
        let exact = exchange(
            &[("Cache-Control", "max-age=10")],
            &[("Cache-Control", "min-fresh=5")],
            105,
        );
        assert_eq!(evaluate(&exact, &Config::default()).decision, "fresh_hit");

        let stale = exchange(
            &[
                ("Cache-Control", "max-age=10, s-maxage=5"),
                ("ETag", "\"stored\""),
            ],
            &[("Cache-Control", "max-stale=10")],
            108,
        );
        let result = evaluate(&stale, &Config::default());
        assert_eq!(result.decision, "conditional_request");
        assert_eq!(result.reason_code, "must_revalidate_stale");
    }

    #[test]
    fn only_if_cached_suppresses_origin_requests() {
        let stale = exchange(
            &[("Cache-Control", "max-age=1"), ("ETag", "\"stored\"")],
            &[("Cache-Control", "only-if-cached")],
            105,
        );
        let result = evaluate(&stale, &Config::default());
        assert_eq!(result.decision, "cache_miss");
        assert_eq!(result.reason_code, "only_if_cached_miss");
        assert!(result.conditional_request.is_none());
    }

    #[test]
    fn revalidation_outcomes_have_stable_codes_and_bounded_stale_fallback() {
        let stale = exchange(
            &[
                ("Cache-Control", "max-age=5, stale-if-error=10"),
                ("ETag", "\"stored\""),
            ],
            &[],
            110,
        );
        let not_modified = evaluate_revalidation(&stale, &Config::default(), 304);
        assert_eq!(not_modified.decision, "fresh_hit");
        assert_eq!(not_modified.reason_code, "revalidated_not_modified");
        let modified = evaluate_revalidation(&stale, &Config::default(), 200);
        assert_eq!(modified.reason_code, "revalidation_modified");
        let fallback = evaluate_revalidation(&stale, &Config::default(), 503);
        assert_eq!(fallback.decision, "stale_hit");
        assert_eq!(fallback.reason_code, "stale_if_error");
        assert!(fallback.stale_served);

        let constrained = exchange(
            &[("Cache-Control", "max-age=5, stale-if-error=10")],
            &[("Cache-Control", "max-age=2")],
            110,
        );
        let refused = evaluate_revalidation(&constrained, &Config::default(), 503);
        assert_eq!(refused.reason_code, "revalidation_failed");

        let too_old = exchange(
            &[("Cache-Control", "max-age=5, stale-if-error=10")],
            &[],
            120,
        );
        let failed = evaluate_revalidation(&too_old, &Config::default(), 503);
        assert_eq!(failed.decision, "origin_fetch");
        assert_eq!(failed.reason_code, "revalidation_failed");
    }
}
