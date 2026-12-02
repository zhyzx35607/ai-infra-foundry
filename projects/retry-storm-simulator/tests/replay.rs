use retry_storm_simulator::{simulate, Scenario};
const HEALTHY: &str = r#"{"seed":7,"duration_ms":100,"max_events":10000,"services":[{"name":"front","capacity_per_ms":2.0,"queue_limit":10},{"name":"store","capacity_per_ms":2.0,"queue_limit":10}],"dependencies":[{"caller":"front","callee":"store","latency_ms":1,"policy":{"max_retries":2,"timeout_ms":5,"backoff_ms":2,"max_backoff_ms":8,"jitter_percent":25}}],"arrivals":[{"service":"front","at_ms":0,"requests":3}]}"#;
const DEGRADED: &str = r#"{"seed":7,"duration_ms":100,"max_events":10000,"services":[{"name":"front","capacity_per_ms":2.0,"queue_limit":10},{"name":"store","capacity_per_ms":0.2,"queue_limit":1}],"dependencies":[{"caller":"front","callee":"store","latency_ms":10,"policy":{"max_retries":2,"timeout_ms":2,"backoff_ms":2,"max_backoff_ms":8,"jitter_percent":25}}],"arrivals":[{"service":"front","at_ms":0,"requests":3}]}"#;
#[test]
fn seeded_replays_are_identical_and_degradation_is_attributed() {
    let h: Scenario = serde_json::from_str(HEALTHY).unwrap();
    let a = simulate(&h).unwrap();
    let b = simulate(&h).unwrap();
    assert_eq!(a.events_processed, b.events_processed);
    assert_eq!(a.events_processed, 12);
    assert_eq!(a.services["front"].retries, 0);
    let d: Scenario = serde_json::from_str(DEGRADED).unwrap();
    let x = simulate(&d).unwrap();
    assert_eq!(x, simulate(&d).unwrap());
    assert!(x.events_processed > 12);
    assert!(x.services["front"].retries > 0);
    assert_eq!(x.propagation_path, vec!["front".to_string()]);
}
#[test]
fn rejects_cycles_and_stops_at_event_budget() {
    let mut s: Scenario = serde_json::from_str(HEALTHY).unwrap();
    s.dependencies.push(serde_json::from_str(r#"{"caller":"store","callee":"front","latency_ms":1,"policy":{"max_retries":1,"timeout_ms":2,"backoff_ms":1,"max_backoff_ms":2,"jitter_percent":0}}"#).unwrap());
    assert!(s.validate().is_err());
    let mut d: Scenario = serde_json::from_str(DEGRADED).unwrap();
    d.max_events = 2;
    assert!(simulate(&d).unwrap_err().contains("event limit"));
}
