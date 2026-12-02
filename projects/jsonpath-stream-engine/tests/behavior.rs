use jsonpath_stream_engine::{compile, evaluate, Limits, QueryError, Step};
use serde_json::{json, Value};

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

#[test]
fn compiled_ir_and_streaming_reader_match_reference_with_byte_cap() {
    let input =
        br#"{"items":[{"score":3,"name":"a"},{"score":8,"name":"b"},{"score":12,"name":"c"}]}"#;
    let query = compile("$.items[?(@.score >= 8)].name").unwrap();
    assert_eq!(query.version, 1);
    assert!(matches!(query.steps[1], Step::Filter { .. }));

    let (actual, stats) = evaluate(input.as_slice(), &query, &Limits::default()).unwrap();
    let tree: Value = serde_json::from_slice(input).unwrap();
    let expected = tree["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["score"].as_i64().unwrap() >= 8)
        .map(|item| item["name"].clone())
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert_eq!(stats.input_bytes, input.len());
    assert!(matches!(
        evaluate(
            input.as_slice(),
            &query,
            &Limits {
                max_input_bytes: input.len() - 1,
                ..Limits::default()
            }
        ),
        Err(QueryError::Limit(_))
    ));
}

#[test]
fn preserves_object_source_order_and_python_negative_slices() {
    let (ordered, _) = evaluate(
        br#"{"z":1,"a":2,"m":3}"#.as_slice(),
        &compile("$.*").unwrap(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(ordered, vec![json!(1), json!(2), json!(3)]);

    let (reversed, _) = evaluate(
        br#"[0,1,2,3,4]"#.as_slice(),
        &compile("$[::-1]").unwrap(),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        reversed,
        vec![json!(4), json!(3), json!(2), json!(1), json!(0)]
    );
}
