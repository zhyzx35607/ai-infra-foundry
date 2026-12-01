use serde_json::json;
use token_budget_estimator::{budget, parse_request, ConservativeTokenizer, ExactTokenizer};

fn request(text: &str) -> token_budget_estimator::Request {
    parse_request(json!({"messages":[{"role":"user","content":[{"type":"text","text":text}]}]}))
        .unwrap()
}

#[test]
fn exact_adapter_reports_exact_components_without_margin() {
    let exact = ExactTokenizer(|s: &str| Ok(s.split_whitespace().count() as u64));
    let result = budget(&request("one two"), 8, &exact).unwrap();
    assert!(result.exact);
    assert_eq!(result.components.uncertainty_margin, 0);
    assert_eq!(result.components.text, 2);
}

#[test]
fn conservative_estimate_adds_margin_and_observes_limit() {
    let result = budget(&request("hello world"), 6, &ConservativeTokenizer).unwrap();
    assert!(!result.exact);
    assert!(result.components.uncertainty_margin > 0);
    assert!(!result.fits);
    assert_eq!(result.overflow_tokens, result.total_tokens - 6);
}

#[test]
fn checked_totals_reject_overflow() {
    let req = parse_request(
        json!({"messages":[{"role":"user","content":[{"type":"image","tokens":u64::MAX}]}]}),
    )
    .unwrap();
    assert!(budget(&req, u64::MAX, &ExactTokenizer(|_: &str| Ok(0))).is_err());
}
