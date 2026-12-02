use jsonpath_stream_engine::{compile, evaluate, Limits, QueryError};
use serde_json::json;

#[test]
fn nested_filter_recursive_order_and_limits() {
    let doc = br#"{"groups":[{"members":[{"name":"a","score":8},{"name":"b","score":2}]},{"members":[{"name":"c","score":9}]}],"meta":{"name":"root"}}"#;
    let q = compile("$.groups[*].members[?(@.score >= 8)].name").unwrap();
    let (result, _) = evaluate(doc.as_slice(), &q, &Limits::default()).unwrap();
    assert_eq!(result, vec![json!("a"), json!("c")]);
    let q = compile("$..name").unwrap();
    let (result, _) = evaluate(doc.as_slice(), &q, &Limits::default()).unwrap();
    assert_eq!(
        result,
        vec![json!("a"), json!("b"), json!("c"), json!("root")]
    );
    let limits = Limits {
        max_matches: 1,
        ..Limits::default()
    };
    assert!(matches!(
        evaluate(doc.as_slice(), &compile("$..name").unwrap(), &limits),
        Err(QueryError::Limit(_))
    ));
}

#[test]
fn slices_invalid_queries_and_depth_limit() {
    let (result, _) = evaluate(
        br#"[0,1,2,3,4]"#.as_slice(),
        &compile("$[1:5:2]").unwrap(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(result, vec![json!(1), json!(3)]);
    assert!(compile("$.items[?(@.x == nope)]").is_err());
    let limits = Limits {
        max_depth: 1,
        ..Limits::default()
    };
    assert!(evaluate(
        br#"{"a":{"b":1}}"#.as_slice(),
        &compile("$").unwrap(),
        &limits
    )
    .is_err());
}
