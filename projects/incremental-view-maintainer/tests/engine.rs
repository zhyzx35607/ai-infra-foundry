use incremental_view_maintainer::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
fn row(values: &[(&str, Value)]) -> Row {
    values
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}
fn schema(name: &str, fields: Vec<(&str, FieldType)>, key: Vec<&str>) -> RelationSchema {
    RelationSchema {
        name: name.into(),
        fields: fields
            .into_iter()
            .map(|(name, kind)| Field {
                name: name.into(),
                kind,
            })
            .collect(),
        key: key.into_iter().map(str::to_string).collect(),
    }
}
#[test]
fn grouped_deltas_and_atomic_rejection() {
    let mut e = Engine::default();
    e.apply(Event::Define {
        schema: schema(
            "sales",
            vec![
                ("id", FieldType::Integer),
                ("team", FieldType::String),
                ("amount", FieldType::Integer),
            ],
            vec!["id"],
        ),
    })
    .unwrap();
    e.apply(Event::Aggregate {
        name: "totals".into(),
        relation: "sales".into(),
        group_by: vec!["team".into()],
        measures: vec![
            Measure::Count,
            Measure::Sum {
                field: "amount".into(),
            },
            Measure::Min {
                field: "amount".into(),
            },
            Measure::Max {
                field: "amount".into(),
            },
        ],
    })
    .unwrap();
    let a = row(&[("id", json!(1)), ("team", json!("a")), ("amount", json!(7))]);
    let b = row(&[("id", json!(2)), ("team", json!("a")), ("amount", json!(3))]);
    e.apply(Event::Delta {
        relation: "sales".into(),
        changes: vec![
            RowDelta {
                row: a.clone(),
                weight: 2,
            },
            RowDelta {
                row: b.clone(),
                weight: 1,
            },
        ],
    })
    .unwrap();
    let before = e
        .apply(Event::Delta {
            relation: "sales".into(),
            changes: vec![
                RowDelta {
                    row: a.clone(),
                    weight: -1,
                },
                RowDelta { row: b, weight: -2 },
            ],
        })
        .unwrap_err();
    assert!(matches!(before, EngineError::Underflow(_)));
    let snap = e
        .apply(Event::Delta {
            relation: "sales".into(),
            changes: vec![RowDelta { row: a, weight: -1 }],
        })
        .unwrap();
    let agg = &snap.views["totals"][0].row;
    assert_eq!(agg["count_0"], json!(2));
    assert_eq!(agg["sum_1"], json!(10));
    assert_eq!(agg["min_2"], json!(3));
    assert_eq!(agg["max_3"], json!(7));
}
#[test]
fn joins_respect_duplicate_multiplicity_and_deletes() {
    let mut e = Engine::default();
    for (n, id) in [("l", "id"), ("r", "rid")] {
        e.apply(Event::Define {
            schema: schema(
                n,
                vec![(id, FieldType::Integer), ("key", FieldType::String)],
                vec![id],
            ),
        })
        .unwrap();
    }
    e.apply(Event::Join {
        name: "j".into(),
        left: "l".into(),
        right: "r".into(),
        left_key: "key".into(),
        right_key: "key".into(),
    })
    .unwrap();
    let l = row(&[("id", json!(1)), ("key", json!("x"))]);
    let r = row(&[("rid", json!(2)), ("key", json!("x"))]);
    let s = e
        .apply(Event::Delta {
            relation: "l".into(),
            changes: vec![RowDelta {
                row: l.clone(),
                weight: 2,
            }],
        })
        .unwrap();
    assert!(s.views["j"].is_empty());
    let s = e
        .apply(Event::Delta {
            relation: "r".into(),
            changes: vec![RowDelta {
                row: r.clone(),
                weight: 3,
            }],
        })
        .unwrap();
    assert_eq!(s.views["j"][0].multiplicity, 6);
    let s = e
        .apply(Event::Delta {
            relation: "l".into(),
            changes: vec![RowDelta { row: l, weight: -1 }],
        })
        .unwrap();
    assert_eq!(s.views["j"][0].multiplicity, 3);
}

#[test]
fn seeded_mixed_batches_match_recomputation() {
    let mut e = Engine::default();
    e.apply(Event::Define {
        schema: schema(
            "t",
            vec![
                ("id", FieldType::Integer),
                ("g", FieldType::String),
                ("v", FieldType::Integer),
            ],
            vec!["id"],
        ),
    })
    .unwrap();
    e.apply(Event::Aggregate {
        name: "a".into(),
        relation: "t".into(),
        group_by: vec!["g".into()],
        measures: vec![
            Measure::Count,
            Measure::Sum { field: "v".into() },
            Measure::Min { field: "v".into() },
            Measure::Max { field: "v".into() },
        ],
    })
    .unwrap();
    let mut live = BTreeMap::<i64, Row>::new();
    let mut seed = 0x5eed_u64;
    for batch in 0..80 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let id = ((seed >> 32) % 16) as i64;
        let d = if live.contains_key(&id) && seed & 1 == 0 {
            let r = live.remove(&id).unwrap();
            RowDelta { row: r, weight: -1 }
        } else if let std::collections::btree_map::Entry::Vacant(entry) = live.entry(id) {
            let r = row(&[
                ("id", json!(id)),
                ("g", json!(if id % 2 == 0 { "even" } else { "odd" })),
                ("v", json!((id * 7 + batch) % 23 - 11)),
            ]);
            entry.insert(r.clone());
            RowDelta { row: r, weight: 1 }
        } else {
            continue;
        };
        let got = e
            .apply(Event::Delta {
                relation: "t".into(),
                changes: vec![d],
            })
            .unwrap();
        let mut fresh = Engine::default();
        fresh
            .apply(Event::Define {
                schema: schema(
                    "t",
                    vec![
                        ("id", FieldType::Integer),
                        ("g", FieldType::String),
                        ("v", FieldType::Integer),
                    ],
                    vec!["id"],
                ),
            })
            .unwrap();
        fresh
            .apply(Event::Aggregate {
                name: "a".into(),
                relation: "t".into(),
                group_by: vec!["g".into()],
                measures: vec![
                    Measure::Count,
                    Measure::Sum { field: "v".into() },
                    Measure::Min { field: "v".into() },
                    Measure::Max { field: "v".into() },
                ],
            })
            .unwrap();
        if !live.is_empty() {
            fresh
                .apply(Event::Delta {
                    relation: "t".into(),
                    changes: live
                        .values()
                        .cloned()
                        .map(|row| RowDelta { row, weight: 1 })
                        .collect(),
                })
                .unwrap();
        }
        assert_eq!(got.views, fresh.current_views());
    }
}
