use python_dependency_resolver::{resolve, Snapshot};
fn input(roots: serde_json::Value, packages: serde_json::Value) -> Snapshot {
    serde_json::from_value(serde_json::json!({"schema_version":1,"environment":{"python_version":"3.11"},"roots":roots,"packages":packages})).unwrap()
}
#[test]
fn backtracks_and_orders_lock() {
    let s = input(
        serde_json::json!([{"name":"a"}]),
        serde_json::json!([{"name":"a","releases":[{"version":"2","dependencies":[{"name":"b","specifier":"<1"}]},{"version":"1","dependencies":[{"name":"b","specifier":"<2"}]}]},{"name":"b","releases":[{"version":"1"}]}]),
    );
    let p = resolve(&s).unwrap();
    assert_eq!(
        p.packages
            .iter()
            .map(|x| x.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(p.packages[0].version, "1");
}
#[test]
fn marker_filters_dependency_and_conflicts_explain_chain() {
    let s = input(
        serde_json::json!([{"name":"a"}]),
        serde_json::json!([{"name":"a","releases":[{"version":"1","dependencies":[{"name":"missing","marker":"python_version == '3.9'"}]}]}]),
    );
    assert_eq!(resolve(&s).unwrap().packages.len(), 1);
    let bad = input(
        serde_json::json!([{"name":"b","specifier":">=2"}]),
        serde_json::json!([{"name":"b","releases":[{"version":"1"}]}]),
    );
    assert!(resolve(&bad).unwrap_err().contains("root b requires b>=2"));
}
