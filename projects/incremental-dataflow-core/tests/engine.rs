use incremental_dataflow_core::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
fn row(items: &[(&str, Value)]) -> Row {
    items
        .iter()
        .map(|(k, v)| ((*k).into(), v.clone()))
        .collect()
}
fn update(source: &str, rows: Vec<(Row, i64)>) -> SourceUpdate {
    SourceUpdate {
        source: source.into(),
        changes: rows
            .into_iter()
            .map(|(row, weight)| RowDelta { row, weight })
            .collect(),
    }
}
fn setup() -> Engine {
    let mut e = Engine::new(10_000).unwrap();
    e.define(Event::Source {
        name: "left".into(),
        key: vec!["id".into()],
        batch: vec![],
    })
    .unwrap();
    e.define(Event::Source {
        name: "right".into(),
        key: vec!["rid".into()],
        batch: vec![],
    })
    .unwrap();
    e.define(Event::Map {
        name: "mapped".into(),
        input: "left".into(),
        field: "group".into(),
        as_field: "mapped_group".into(),
    })
    .unwrap();
    e.define(Event::Filter {
        name: "selected".into(),
        input: "mapped".into(),
        field: "active".into(),
        equals: json!(true),
    })
    .unwrap();
    e.define(Event::GroupCount {
        name: "counts".into(),
        input: "selected".into(),
        by: vec!["mapped_group".into()],
    })
    .unwrap();
    e.define(Event::Join {
        name: "joined".into(),
        left: "left".into(),
        right: "right".into(),
        left_key: "group".into(),
        right_key: "group".into(),
    })
    .unwrap();
    e
}
#[test]
fn consolidation_is_ordered_and_overflow_safe() {
    let records = vec![
        Diff {
            key: "k",
            value: 1,
            weight: 3,
        },
        Diff {
            key: "k",
            value: 1,
            weight: -3,
        },
        Diff {
            key: "a",
            value: 2,
            weight: 1,
        },
    ];
    assert_eq!(
        consolidate(records).unwrap(),
        vec![Diff {
            key: "a",
            value: 2,
            weight: 1
        }]
    );
    assert!(matches!(
        consolidate(vec![
            Diff {
                key: 1,
                value: 0,
                weight: i64::MAX
            },
            Diff {
                key: 1,
                value: 0,
                weight: 1
            }
        ]),
        Err(EngineError::Overflow(_))
    ));
}
#[test]
fn seeded_insert_update_retraction_join_and_recompute() {
    let mut engine = setup();
    let mut rng = 0x5eed_u64;
    let mut live = BTreeMap::<i64, (Row, Row)>::new();
    for step in 0..100 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let id = ((rng >> 32) % 12) as i64;
        let mut changes = Vec::new();
        if let Some((left, right)) = live.remove(&id) {
            changes.push((left, -1));
            changes.push((right, -1));
        } else {
            let group = format!("g{}", id % 3);
            let left = row(&[
                ("id", json!(id)),
                ("group", json!(group)),
                ("active", json!(step % 2 == 0)),
            ]);
            let right = row(&[
                ("rid", json!(id + 100)),
                ("group", json!(format!("g{}", (id + step as i64) % 3))),
            ]);
            changes.push((left.clone(), 1));
            changes.push((right.clone(), 1));
            live.insert(id, (left, right));
        }
        let mut inputs = Vec::new();
        if !changes.is_empty() {
            let left: Vec<(Row, i64)> = changes
                .iter()
                .filter(|(r, _)| r.contains_key("id"))
                .cloned()
                .collect();
            let right: Vec<(Row, i64)> = changes
                .iter()
                .filter(|(r, _)| r.contains_key("rid"))
                .cloned()
                .collect();
            if !left.is_empty() {
                inputs.push(update("left", left));
            }
            if !right.is_empty() {
                inputs.push(update("right", right));
            }
        }
        let snapshot = engine.run_step(inputs).unwrap();
        for name in ["mapped", "selected", "counts", "joined"] {
            assert_eq!(
                snapshot.views[name],
                engine.full_recompute(name).unwrap(),
                "step {step} operator {name}"
            );
        }
    }
}
#[test]
fn rejected_buffer_limit_does_not_mutate_state() {
    let mut e = Engine::new(1).unwrap();
    e.define(Event::Source {
        name: "s".into(),
        key: vec![],
        batch: vec![],
    })
    .unwrap();
    let first = row(&[("v", json!(1))]);
    let second = row(&[("v", json!(2))]);
    assert!(matches!(
        e.run_step(vec![update("s", vec![(first.clone(), 1), (second, 1)])]),
        Err(EngineError::Limit(_))
    ));
    assert!(e.full_recompute("s").unwrap().is_empty());
}
