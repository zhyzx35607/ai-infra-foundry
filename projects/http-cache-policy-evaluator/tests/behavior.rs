use http_cache_policy_evaluator::{evaluate, CacheContext, Headers, Input};
use std::collections::BTreeMap;
fn input(context: CacheContext, req: &[(&str, &str)], res: &[(&str, &str)], now: &str) -> Input {
    Input {
        context,
        request: Headers(
            req.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect::<BTreeMap<_, _>>(),
        ),
        response: Headers(
            res.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        ),
        now: Some(now.into()),
    }
}
const NOW: &str = "Wed, 21 Oct 2015 07:28:00 GMT";
#[test]
fn directive_precedence_and_shared_restrictions() {
    let r = evaluate(input(
        CacheContext::Shared,
        &[],
        &[("cache-control", "max-age=600, s-maxage=60"), ("date", NOW)],
        NOW,
    ));
    assert_eq!(r.freshness_lifetime_seconds, 60);
    let p = evaluate(input(
        CacheContext::Shared,
        &[],
        &[
            ("cache-control", "public, max-age=600, private"),
            ("date", NOW),
        ],
        NOW,
    ));
    assert!(!p.cacheable);
}
#[test]
fn stale_response_revalidates_with_validator() {
    let r = evaluate(input(
        CacheContext::Private,
        &[],
        &[
            ("cache-control", "max-age=10"),
            ("date", "Wed, 21 Oct 2015 07:27:00 GMT"),
            ("age", "20"),
            ("etag", "\"v1\""),
        ],
        NOW,
    ));
    assert!(!r.fresh);
    assert_eq!(r.decision, "revalidate");
    assert_eq!(r.remaining_freshness_seconds, 0);
}
#[test]
fn no_cache_requires_validation_even_when_age_is_zero() {
    let r = evaluate(input(
        CacheContext::Private,
        &[("cache-control", "no-cache")],
        &[("cache-control", "max-age=100"), ("date", NOW)],
        NOW,
    ));
    assert!(!r.fresh);
}

#[test]
fn json_input_and_decision_round_trip() {
    let input: Input = serde_json::from_str(
        r#"{"context":"private","now":"Wed, 21 Oct 2015 07:28:00 GMT","request":{},"response":{"cache-control":"max-age=120","date":"Wed, 21 Oct 2015 07:27:00 GMT"}}"#,
    )
    .unwrap();

    let output = serde_json::to_value(evaluate(input)).unwrap();
    assert_eq!(output["decision"], "serve_from_cache");
    assert_eq!(output["remaining_freshness_seconds"], 60);
}
