use serde_json::{json, Value};
use std::hint::black_box;
use std::time::Instant;
use tool_schema_compiler::Plan;

fn direct_validate(schema: &Value, value: &Value) -> bool {
    match schema.get("type").and_then(Value::as_str).unwrap_or("object") {
        "object" => {
            let Some(object) = value.as_object() else { return false; };
            if schema.get("required").and_then(Value::as_array).is_some_and(|required| required.iter().any(|key| key.as_str().is_some_and(|key| !object.contains_key(key)))) { return false; }
            schema.get("properties").and_then(Value::as_object).is_none_or(|properties| properties.iter().all(|(key, child)| object.get(key).is_none_or(|value| direct_validate(child, value))))
        }
        "array" => value.as_array().is_some_and(|items| schema.get("items").is_some_and(|item_schema| items.iter().all(|item| direct_validate(item_schema, item)))),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn direct_diagnostics(schema: &Value, value: &Value, pointer: &str) -> usize {
    match schema.get("type").and_then(Value::as_str).unwrap_or("object") {
        "object" => {
            let Some(object) = value.as_object() else { return 1; };
            let required_errors = schema.get("required").and_then(Value::as_array).map_or(0, |required| required.iter().filter_map(Value::as_str).filter(|key| !object.contains_key(*key)).count());
            required_errors + schema.get("properties").and_then(Value::as_object).map_or(0, |properties| properties.iter().map(|(key, child)| object.get(key).map_or(0, |value| direct_diagnostics(child, value, &format!("{pointer}/{key}")))).sum())
        }
        "array" => value.as_array().map_or(1, |items| schema.get("items").map_or(1, |item_schema| items.iter().enumerate().map(|(index, item)| direct_diagnostics(item_schema, item, &format!("{pointer}/{index}"))).sum())),
        "string" => usize::from(!value.is_string()),
        "integer" => usize::from(value.as_i64().is_none() && value.as_u64().is_none()),
        "number" => usize::from(!value.is_number()),
        "boolean" => usize::from(!value.is_boolean()),
        "null" => usize::from(!value.is_null()),
        _ => 1,
    }
}

fn main() {
    let schema = json!({"type":"object","required":["call"],"properties":{"call":{"type":"object","required":["tool","arguments"],"properties":{"tool":{"type":"string"},"arguments":{"type":"object","required":["user"],"properties":{"user":{"type":"object","required":["id","roles"],"properties":{"id":{"type":"integer"},"roles":{"type":"array","items":{"type":"string"}}}}}}}}}});
    let payload = json!({"call":{"tool":"lookup","arguments":{"user":{"id":42,"roles":["reader","operator"]}}}});
    let plan = Plan::compile(&schema).expect("benchmark schema should compile");
    let iterations = 500_000;
    let started = Instant::now();
    for _ in 0..iterations { black_box(plan.validate(black_box(&payload)).len()); }
    let compiled = started.elapsed();
    let started = Instant::now();
    for _ in 0..iterations { black_box(direct_diagnostics(black_box(&schema), black_box(&payload), "")); }
    let direct = started.elapsed();
    let validation_only_started = Instant::now();
    for _ in 0..iterations { black_box(direct_validate(black_box(&schema), black_box(&payload))); }
    println!("iterations={iterations} compiled_diagnostics={compiled:?} direct_diagnostics={direct:?} direct_validity_only={:?}", validation_only_started.elapsed());
}
