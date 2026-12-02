use logical_clock_toolkit::{merge_streams, replay, ClockError, Event, HybridClock, NodeId, Timestamp};

#[test]
fn rollback_merge_replay_are_deterministic_and_preserve_streams() {
    let node = NodeId::new("node-a").unwrap();
    let trace = "{\"version\":1,\"record\":{\"op\":\"tick\",\"now\":10}}\n{\"version\":1,\"record\":{\"op\":\"tick\",\"now\":4}}\n{\"version\":1,\"record\":{\"op\":\"event\",\"stream\":\"a\",\"sequence\":0,\"value\":\"first\"}}\n{\"version\":1,\"record\":{\"op\":\"event\",\"stream\":\"b\",\"sequence\":0,\"value\":\"other\"}}\n{\"version\":1,\"record\":{\"op\":\"event\",\"stream\":\"a\",\"sequence\":1,\"value\":\"second\"}}\n";
    let a = replay(node.clone(), trace).unwrap();
    let b = replay(node, trace).unwrap();
    assert_eq!(a.clocks, b.clocks);
    assert!(a.clocks.windows(2).all(|w| w[0] < w[1]));
    let merged = merge_streams(&a.streams).unwrap();
    let a_positions: Vec<_> = merged.events.iter().filter(|e| e.stream == "a").map(|e| e.sequence).collect();
    assert_eq!(a_positions, [0, 1]);
    assert_eq!(merge_streams(&a.streams).unwrap(), merged);
}

#[test]
fn invalid_identity_and_logical_exhaustion_are_explicit() {
    assert!(matches!(NodeId::new("bad\nnode"), Err(ClockError::InvalidNodeId(_))));
    let mut clock = HybridClock::with_max_logical(NodeId::new("n").unwrap(), 0);
    clock.tick(5).unwrap();
    assert_eq!(clock.tick(5), Err(ClockError::LogicalCounterExhausted));
}

#[test]
fn merge_reports_equal_hlc_ambiguity() {
    let node = NodeId::new("n").unwrap();
    let ts = Timestamp { physical: 9, logical: 0, node };
    let make = |stream: &str| vec![Event { stream: stream.into(), sequence: 0, timestamp: ts.clone(), value: 1 }];
    let merged = merge_streams(&[make("b"), make("a")]).unwrap();
    assert_eq!(merged.ambiguous_pairs, 1);
    assert_eq!(merged.events[0].stream, "a");
}
