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
    assert_eq!(r.flows[0].rttvar_ms, Some(3.75));
    assert_eq!(r.flows[0].final_rto_ms, 25);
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
    assert_eq!(r.flows[0].final_rto_ms, 40);
    let backoffs: Vec<_> = r
        .timeline
        .iter()
        .filter(|line| line.contains("backoff_rto="))
        .map(String::as_str)
        .collect();
    assert_eq!(
        backoffs,
        [
            "10ms flow=loss segment=1 timeout=1 backoff_rto=20ms retransmit attempt=2 next_deadline=30ms",
            "30ms flow=loss segment=1 timeout=2 backoff_rto=40ms retransmit attempt=3 next_deadline=70ms",
        ]
    );
}

#[test]
fn delayed_ack_crossing_timer_is_attributed_as_spurious() {
    let r = fixture("delayed-ack");
    assert_eq!(
        (
            r.flows[0].timeouts,
            r.flows[0].transmissions,
            r.flows[0].spurious_timeouts,
            r.flows[0].final_rto_ms,
        ),
        (1, 2, 1, 40)
    );
    assert_eq!(
        r.timeline
            .iter()
            .filter(|line| line.contains("timeout=") || line.contains("spurious timeout"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "20ms flow=delayed segment=1 timeout=1 backoff_rto=40ms retransmit attempt=2 next_deadline=60ms",
            "35ms flow=delayed segment=1 ACK after 1 timeout(s): spurious timeout",
        ]
    );
}
