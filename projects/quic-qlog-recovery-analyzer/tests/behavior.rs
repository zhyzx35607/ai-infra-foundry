use quic_qlog_recovery_analyzer::{analyze_jsonl, read_jsonl};
use std::io::Cursor;

#[test]
fn loss_retransmission_ack_reconstructs_episode_deterministically() {
    let input = include_bytes!("../fixtures/loss.jsonl");
    let first = analyze_jsonl(Cursor::new(input), 4096).unwrap();
    let second = analyze_jsonl(Cursor::new(input), 4096).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.packets.len(), 2);
    assert_eq!(first.packets[0].lost_time, Some(1.2));
    assert_eq!(first.packets[0].retransmitted_as, Some(11));
    assert_eq!(first.episodes.len(), 1);
    assert!((first.episodes[0].loss_to_detection - 0.2).abs() < 1e-9);
    assert_eq!(first.episodes[0].retransmission_count, 1);
    assert_eq!(first.episodes[0].recovery_duration, Some(0.8));
}

#[test]
fn malformed_reordered_and_oversize_records_are_diagnosed_and_clamped() {
    let data = b"{\"time\":2,\"name\":\"x\"}\n{\"time\":1,\"name\":\"y\"}\n{\"time\":3,\"name\":\"z\"}\nxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n";
    let ingested = read_jsonl(Cursor::new(data), 100).unwrap();
    assert_eq!(ingested.events.len(), 3);
    assert_eq!(ingested.events[1].time, 2.0);
    assert!(ingested.diagnostics.iter().any(|d| d.message.contains("timestamp precedes")));
    assert!(ingested.diagnostics.iter().any(|d| d.message.contains("byte limit")));
}
