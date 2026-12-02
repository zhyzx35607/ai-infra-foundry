use resilience_state_machine::{replay, Event, Outcome, Policy, BreakerState};

fn policy() -> Policy { Policy { name:"seeded".into(), failure_threshold:2, window_ms:100, open_ms:10, half_open_probes:1, concurrency:1, queue_limit:1 } }
fn events() -> Vec<Event> { [ (0,"a",Outcome::Failure), (1,"b",Outcome::Timeout), (12,"c",Outcome::ProbeSuccess), (13,"d",Outcome::Success) ].into_iter().map(|(at_ms,id,outcome)| Event { at_ms, id:id.into(), duration_ms:0, outcome }).collect() }

#[test]
fn replay_is_deterministic_and_recovers_through_probe() {
    let a = serde_json::to_vec(&replay(&policy(), &events())).unwrap();
    let b = serde_json::to_vec(&replay(&policy(), &events())).unwrap();
    assert_eq!(a,b);
    let report: serde_json::Value = serde_json::from_slice(&a).unwrap();
    assert_eq!(report["transitions"][0]["to"], "open");
    assert_eq!(report["transitions"][1]["to"], "half_open");
    assert_eq!(report["transitions"][2]["to"], "closed");
    assert!(report["max_admitted"].as_u64().unwrap() <= 2);
    assert_eq!(report["recovery_ms"], 12);
    let _ = BreakerState::Closed;
}
