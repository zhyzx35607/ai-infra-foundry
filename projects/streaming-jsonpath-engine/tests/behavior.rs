use serde_json::json;
use streaming_jsonpath_engine::{evaluate, parse, Limits, Outcome};

fn run(doc: &str, q: &str, limits: Limits) -> Outcome {
    evaluate(doc.as_bytes(), q, &limits)
}
#[test]
fn nested_selection_wildcard_and_filter() {
    let lim = Limits::default();
    assert!(
        matches!(run(r#"{"store":{"books":[{"title":"A","price":4},{"title":"B","price":9}]}}"#,"$.store.books[1].title",lim.clone()),Outcome::Ok{results} if results==vec![json!("B")])
    );
    assert!(
        matches!(run(r#"{"items":[{"v":1},{"v":3},{"v":5}]}"#,"$.items[?(@.v >= 3)]",lim),Outcome::Ok{results} if results==vec![json!({"v":3}),json!({"v":5})])
    );
}
#[test]
fn stable_query_spans_and_budgets() {
    let e = parse("$.a[-1]").unwrap_err();
    assert_eq!(e.kind, "unsupported");
    assert!(e.start > 0);
    let lim = Limits {
        max_input_bytes: 1024,
        max_depth: 8,
        max_results: 1,
        ..Limits::default()
    };
    assert!(
        matches!(run(r#"{"a":[1,2]}"#,"$.a[*]",lim.clone()),Outcome::Error{error} if error.code=="result_limit")
    );
    assert!(
        matches!(evaluate(r#"{"a":1}"#.as_bytes(),"$",&Limits{max_input_bytes:3,..lim}),Outcome::Error{error} if error.code=="input_limit")
    );
}
#[test]
fn malformed_and_depth_exhaustion() {
    assert!(
        matches!(run("{}","$.a[?(@.v == )]",Limits::default()),Outcome::Error{error} if error.code=="syntax")
    );
    assert!(
        matches!(run(r#"{"a":{"b":1}}"#,"$",Limits{max_depth:1,..Limits::default()}),Outcome::Error{error} if error.code=="depth_limit")
    );
}

#[test]
fn query_budgets_and_input_error_locations_are_reported() {
    let limits = Limits {
        max_query_bytes: 2,
        ..Limits::default()
    };
    assert!(matches!(
        evaluate("{}".as_bytes(), "$.a", &limits),
        Outcome::Error { error } if error.code == "query_limit" && error.start == Some(2)
    ));

    assert!(matches!(
        evaluate("{\"a\":}".as_bytes(), "$", &Limits::default()),
        Outcome::Error { error } if error.code == "invalid_json" && error.line == Some(1) && error.column.is_some()
    ));
}
