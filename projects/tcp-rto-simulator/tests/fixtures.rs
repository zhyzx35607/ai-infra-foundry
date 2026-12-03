use tcp_rto_simulator::{parse, simulate};

fn fixture(name: &str) -> tcp_rto_simulator::Report {
    let input = std::fs::read_to_string(format!(
        "{}/fixtures/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    simulate(&parse(&input).unwrap()).unwrap()
}

#[test]
fn stable_rtt_has_no_retries_and_converges() {
    let r = fixture("stable-rtt");
    assert_eq!((r.flows[0].timeouts, r.flows[0].transmissions), (0, 2));
    assert_eq!(r.flows[0].srtt_ms, Some(10.0));
}

#[test]
fn loss_burst_exposes_exponential_backoff_and_late_ack() {
    let r = fixture("loss-burst");
    assert_eq!(
        (
            r.flows[0].timeouts,
            r.flows[0].transmissions,
            r.flows[0].spurious_timeouts
        ),
        (2, 3, 1)
    );
    assert!(r
        .timeline
        .iter()
        .any(|line| line.contains("backoff_rto=40ms")));
}

#[test]
fn delayed_ack_crossing_timer_is_attributed_as_spurious() {
    let r = fixture("delayed-ack");
    assert_eq!((r.flows[0].timeouts, r.flows[0].spurious_timeouts), (1, 1));
    assert!(r
        .timeline
        .iter()
        .any(|line| line.contains("spurious timeout")));
}
