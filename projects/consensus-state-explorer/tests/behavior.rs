use consensus_state_explorer::{Bounds, Faults, Model, Transition};
use std::{collections::BTreeMap, fs};

fn fixture(name: &str) -> Model {
    serde_json::from_str(&fs::read_to_string(format!("fixtures/{name}.json")).unwrap()).unwrap()
}

#[test]
fn safe_fixture_exhausts_and_faulty_fixture_has_reproducible_minimal_counterexample() {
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
    let counterexample = first.counterexample.unwrap();
    assert_eq!(counterexample.invariant, "agreement");
    assert_eq!(counterexample.location, ["a", "b"]);
    assert_eq!(counterexample.depth, 2);
    assert_eq!(counterexample.trace.len(), counterexample.depth);
    assert_eq!(counterexample, second.counterexample.unwrap());
    assert!(!first.truncated);
}

#[test]
fn reorder_and_delivery_are_explicit_replayable_fault_steps() {
    let json = r#"
    {
      "nodes": [
        {"id":"a", "variables":{"phase":["first", "second", "done"]}},
        {"id":"b", "variables":{"status":["none", "bad"]}}
      ],
      "initial": [{"phase":"first"}, {"status":"none"}],
      "transitions": [
        {"name":"send-head", "node":"a", "when":[{"var":"phase", "equals":"first"}], "set":{"phase":"second"}, "send":{"to":"b", "kind":"head"}},
        {"name":"send-target", "node":"a", "when":[{"var":"phase", "equals":"second"}], "set":{"phase":"done"}, "send":{"to":"b", "kind":"target"}},
        {"name":"accept-target", "node":"b", "when":[{"var":"status", "equals":"none"}], "set":{"status":"bad"}, "receive":"target"}
      ],
      "invariants": [{"name":"bad-state", "when":[{"var":"status", "equals":"bad"}]}],
      "max_messages": 3,
      "faults": {"loss":false, "duplication":false, "reordering":true, "crash_restart":false}
    }
    "#;
    let model: Model = serde_json::from_str(json).unwrap();
    let report = model
        .explore(Bounds {
            max_states: 1_000,
            max_depth: 8,
        })
        .unwrap();
    let counterexample = report.counterexample.unwrap();
    assert_eq!(counterexample.depth, 4);
    assert!(counterexample.trace.iter().any(|step| matches!(
        step.action,
        consensus_state_explorer::Action::Reorder { .. }
    )));
    assert!(counterexample.trace.iter().any(|step| matches!(
        step.action,
        consensus_state_explorer::Action::Deliver { ref message, .. }
            if message.kind == "target"
    )));
}

#[test]
fn loss_duplication_and_crash_restart_are_explored_as_schedule_actions() {
    let loss_model = r#"
    {
      "nodes": [
        {"id":"a", "variables":{"phase":["first", "second", "done"]}},
        {"id":"b", "variables":{"status":["none", "bad"]}}
      ],
      "initial": [{"phase":"first"}, {"status":"none"}],
      "transitions": [
        {"name":"send-head", "node":"a", "when":[{"var":"phase", "equals":"first"}], "set":{"phase":"second"}, "send":{"to":"b", "kind":"head"}},
        {"name":"send-target", "node":"a", "when":[{"var":"phase", "equals":"second"}], "set":{"phase":"done"}, "send":{"to":"b", "kind":"target"}},
        {"name":"accept-target", "node":"b", "when":[{"var":"status", "equals":"none"}], "set":{"status":"bad"}, "receive":"target"}
      ],
      "invariants": [{"name":"bad-state", "when":[{"var":"status", "equals":"bad"}]}],
      "max_messages": 3,
      "faults": {"loss":true, "duplication":false, "reordering":false, "crash_restart":false}
    }
    "#;
    let loss: Model = serde_json::from_str(loss_model).unwrap();
    let loss_trace = loss
        .explore(Bounds {
            max_states: 1_000,
            max_depth: 8,
        })
        .unwrap()
        .counterexample
        .unwrap()
        .trace;
    assert!(loss_trace.iter().any(|step| matches!(
        &step.action,
        consensus_state_explorer::Action::Lose { message, .. }
            if message.kind == "head"
    )));

    let duplication_model = r#"
    {
      "nodes": [
        {"id":"a", "variables":{"phase":["ready", "sent"]}},
        {"id":"b", "variables":{"status":["none", "once", "bad"]}}
      ],
      "initial": [{"phase":"ready"}, {"status":"none"}],
      "transitions": [
        {"name":"send-once", "node":"a", "when":[{"var":"phase", "equals":"ready"}], "set":{"phase":"sent"}, "send":{"to":"b", "kind":"vote"}},
        {"name":"first-vote", "node":"b", "when":[{"var":"status", "equals":"none"}], "set":{"status":"once"}, "receive":"vote"},
        {"name":"duplicate-vote", "node":"b", "when":[{"var":"status", "equals":"once"}], "set":{"status":"bad"}, "receive":"vote"}
      ],
      "invariants": [{"name":"duplicate-counted", "when":[{"var":"status", "equals":"bad"}]}],
      "max_messages": 2,
      "faults": {"loss":false, "duplication":true, "reordering":false, "crash_restart":false}
    }
    "#;
    let duplication: Model = serde_json::from_str(duplication_model).unwrap();
    let duplicate_trace = duplication
        .explore(Bounds {
            max_states: 1_000,
            max_depth: 8,
        })
        .unwrap()
        .counterexample
        .unwrap()
        .trace;
    assert!(duplicate_trace.iter().any(|step| matches!(
        &step.action,
        consensus_state_explorer::Action::Duplicate { message, .. }
            if message.kind == "vote"
    )));

    let crashes: Model = serde_json::from_str(
        r#"{
          "nodes":[{"id":"a", "variables":{}}, {"id":"b", "variables":{}}],
          "initial":[{}, {}], "transitions":[], "invariants":[], "max_messages":0,
          "faults":{"loss":false, "duplication":false, "reordering":false, "crash_restart":true}
        }"#,
    )
    .unwrap();
    let report = crashes
        .explore(Bounds {
            max_states: 10,
            max_depth: 2,
        })
        .unwrap();
    assert_eq!(report.explored, 4);
    assert!(!report.truncated);
}

#[test]
fn bounds_distinguish_unseen_successors_from_already_explored_cycles() {
    let mut model = fixture("safe");
    model.transitions = vec![Transition {
        name: "stutter".into(),
        node: "a".into(),
        when: Vec::new(),
        set: BTreeMap::new(),
        send: None,
        receive: None,
    }];
    model.faults = Faults {
        loss: false,
        duplication: false,
        reordering: false,
        crash_restart: false,
    };

    let report = model
        .explore(Bounds {
            max_states: 10,
            max_depth: 0,
        })
        .unwrap();
    assert_eq!(report.explored, 1);
    assert!(!report.truncated);

    let bounded = fixture("safe")
        .explore(Bounds {
            max_states: 1,
            max_depth: 8,
        })
        .unwrap();
    assert!(bounded.truncated);
    assert!(bounded.counterexample.is_none());
    assert_eq!(bounded.explored, 1);
}
