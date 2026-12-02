use consensus_state_explorer::{Bounds, Model};
use std::fs;

fn fixture(name: &str) -> Model {
    serde_json::from_str(&fs::read_to_string(format!("fixtures/{name}.json")).unwrap()).unwrap()
}

#[test]
fn safe_model_exhausts_and_faulty_model_has_shortest_reproducible_trace() {
    let bounds = Bounds {
        max_states: 2_000,
        max_depth: 8,
    };
    let safe = fixture("safe").explore(bounds).unwrap();
    assert!(safe.counterexample.is_none(), "{safe:?}");
    assert!(!safe.truncated);
    let model = fixture("faulty");
    let first = model.explore(bounds).unwrap();
    let second = model.explore(bounds).unwrap();
    let trace = first.counterexample.unwrap();
    assert_eq!(trace.invariant, "agreement");
    assert_eq!(trace.depth, 1);
    assert_eq!(trace, second.counterexample.unwrap());
}

#[test]
fn state_bound_is_reported_without_claiming_safety() {
    let report = fixture("safe")
        .explore(Bounds {
            max_states: 1,
            max_depth: 8,
        })
        .unwrap();
    assert!(report.truncated);
    assert!(report.counterexample.is_none());
    assert_eq!(report.explored, 1);
}
