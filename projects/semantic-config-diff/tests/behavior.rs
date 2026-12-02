use semantic_config_diff::{diff, plan_migration, validate, Change, Field, Schema, ValueType};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn field(kind: ValueType, required: bool, default: Option<Value>) -> Field {
    Field {
        kind,
        required,
        default,
        enum_values: None,
        minimum: None,
        maximum: None,
    }
}
fn schema(version: &str, fields: Vec<(&str, Field)>) -> Schema {
    Schema {
        version: version.into(),
        fields: fields
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect::<BTreeMap<_, _>>(),
    }
}

#[test]
fn defaults_order_and_semantic_changes_are_reported_distinctly() {
    let s = schema(
        "v1",
        vec![
            ("mode", field(ValueType::String, false, Some(json!("safe")))),
            ("count", field(ValueType::Integer, false, None)),
        ],
    );
    let result = diff(&s, &json!({"count":2}), &json!({"mode":"safe","count":3})).unwrap();
    assert_eq!(result.changes.len(), 2);
    assert!(result
        .changes
        .iter()
        .any(|c| matches!(c,Change::DefaultOnly{path,..} if path=="mode")));
    assert!(result
        .changes
        .iter()
        .any(|c| matches!(c,Change::Changed{path,..} if path=="count")));
    assert!(diff(
        &s,
        &json!({"count":2,"mode":"safe"}),
        &json!({"mode":"safe","count":2})
    )
    .unwrap()
    .changes
    .is_empty());
}

#[test]
fn invalid_values_and_lossy_migrations_are_rejected() {
    let mut retries = field(ValueType::Integer, false, Some(json!(2)));
    retries.minimum = Some(0.0);
    let old = schema("v1", vec![("retries", retries)]);
    let new = schema(
        "v2",
        vec![("retries", field(ValueType::String, false, None))],
    );
    assert!(!validate(&old, &json!({"retries":-1})).is_empty());
    assert!(plan_migration(&old, &new).unwrap_err().contains("lossy"));
    let required = schema(
        "v2",
        vec![
            ("retries", field(ValueType::Integer, true, None)),
            ("region", field(ValueType::String, true, None)),
        ],
    );
    assert!(plan_migration(&old, &required)
        .unwrap_err()
        .contains("required field"));
}
