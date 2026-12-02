use wasm_gc_heap_planner::{policy_sweep, replay, Policy, TraceEvent};

fn policy(threshold: u64, limit: u64) -> Policy {
    Policy { allocation_threshold_bytes: threshold, heap_limit_bytes: limit, pause_ms_per_mib: 2.0 }
}

#[test]
fn live_set_is_distinct_from_allocation_volume_and_threshold_reclaims_live_objects() {
    let events = vec![
        TraceEvent::Phase { name: "warmup".into() },
        TraceEvent::Allocate { id: "a".into(), size_bytes: 40 },
        TraceEvent::Retain { id: "a".into() },
        TraceEvent::Allocate { id: "b".into(), size_bytes: 60 },
        TraceEvent::Release { id: "b".into() },
        TraceEvent::Allocate { id: "c".into(), size_bytes: 50 },
    ];
    let result = replay(&events, &policy(150, 500));
    assert!(result.valid, "{:?}", result.errors);
    assert_eq!(result.allocated_bytes, 150);
    assert_eq!(result.peak_live_bytes, 100);
    assert_eq!(result.collections, 1);
    assert_eq!(result.reclaimed_bytes, 90);
    assert_eq!(result.phases[1].allocated_bytes, 150);
}

#[test]
fn invalid_object_lifecycle_is_reported() {
    let events = vec![
        TraceEvent::Allocate { id: "x".into(), size_bytes: 10 },
        TraceEvent::Allocate { id: "x".into(), size_bytes: 20 },
    ];
    let result = replay(&events, &policy(100, 200));
    assert!(!result.valid);
    assert!(result.errors.iter().any(|error| error.contains("allocated more than once")));
}

#[test]
fn policy_sweep_order_and_summaries_are_deterministic() {
    let events = vec![
        TraceEvent::Allocate { id: "a".into(), size_bytes: 80 },
        TraceEvent::Allocate { id: "b".into(), size_bytes: 80 },
    ];
    let first = policy_sweep(&events, &[100, 200], &[150], 1.0);
    let second = policy_sweep(&events, &[100, 200], &[150], 1.0);
    assert_eq!(first, second);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].summary.collections, 1);
    assert_eq!(first[1].summary.collections, 1); // Heap cap triggers at the second allocation.
}
