use std::io::Cursor;

use quic_loss_recovery_analyzer::{
    analyze_jsonl, AnalysisLimits, DiagnosticCode, EventOutcome, PacketNumberSpace,
};

fn replay(fixture: &str) -> quic_loss_recovery_analyzer::AnalysisReport {
    analyze_jsonl(Cursor::new(fixture), AnalysisLimits::default()).expect("fixture is readable")
}

#[test]
fn clean_ack_replay_resolves_the_sent_packet_event_by_event() {
    let report = replay(include_str!("../fixtures/clean-ack.jsonl"));
    let transitions = &report.transitions;
    assert_eq!(transitions.len(), 2);
    assert_eq!(transitions[0].after.outstanding_packets, 1);
    assert_eq!(transitions[0].after.outstanding_bytes, 1200);
    assert_eq!(transitions[1].before.outstanding_packets, 1);
    assert_eq!(transitions[1].after.outstanding_packets, 0);
    assert_eq!(transitions[1].after.acknowledged_packets, 1);
    assert_eq!(report.connections["clean"].outstanding_packets, 0);
}

#[test]
fn later_ack_does_not_implicitly_declare_an_earlier_packet_lost() {
    let report = replay(include_str!("../fixtures/reordering.jsonl"));
    assert_eq!(report.transitions.len(), 3);
    assert_eq!(report.transitions[2].after.acknowledged_packets, 1);
    assert_eq!(report.transitions[2].after.outstanding_packets, 1);
    assert_eq!(report.connections["reordered"].outstanding_packets, 1);
    assert_eq!(report.connections["reordered"].loss_declarations, 0);
}

#[test]
fn late_ack_identifies_spurious_loss_and_retransmission_pressure() {
    let report = replay(include_str!("../fixtures/spurious-loss.jsonl"));
    let loss = &report.transitions[2];
    assert_eq!(loss.after.outstanding_packets, 1);
    assert_eq!(loss.after.lost_unacknowledged_packets, 1);
    let retransmission = &report.transitions[3].after;
    assert_eq!(retransmission.retransmissions, 1);
    assert_eq!(retransmission.retransmissions_of_unresolved_packets, 1);
    let late_ack = &report.transitions[4];
    assert_eq!(late_ack.outcome, EventOutcome::AppliedWithDiagnostic);
    assert_eq!(late_ack.after.spurious_loss_candidates, 1);
    assert_eq!(late_ack.after.lost_unacknowledged_packets, 0);
    assert_eq!(report.connections["spurious"].spurious_loss_candidates, 1);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::SpuriousLossCandidate));
}

#[test]
fn pto_replay_exposes_deadlines_probes_and_escalation() {
    let report = replay(include_str!("../fixtures/pto-escalation.jsonl"));
    let transitions = &report.transitions;
    assert_eq!(transitions.len(), 8);
    assert_eq!(transitions[1].after.timer_deadline_ms, Some(100));
    assert_eq!(transitions[2].after.pto_probes, 1);
    assert_eq!(transitions[3].after.pto_count, 1);
    assert_eq!(transitions[3].after.timer_deadline_ms, Some(300));
    assert_eq!(transitions[7].after.pto_count, 3);
    assert_eq!(report.connections["pto"].pto_probes, 3);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::PtoEscalation)
            .count(),
        3
    );
}

#[test]
fn ack_of_ack_eliciting_packet_resets_a_nonzero_pto_count() {
    let trace = concat!(
        r#"{"time_ms":0,"connection_id":"reset","event":{"type":"packet_sent","space":"application_data","packet_number":1}}"#,
        "\n",
        r#"{"time_ms":1,"connection_id":"reset","event":{"type":"timer_update","space":"application_data","deadline_ms":10,"pto_count":1}}"#,
        "\n",
        r#"{"time_ms":10,"connection_id":"reset","event":{"type":"ack_received","space":"application_data","ranges":[{"start":1,"end":1}]}}"#,
        "\n",
        r#"{"time_ms":11,"connection_id":"reset","event":{"type":"timer_update","space":"application_data","deadline_ms":null,"pto_count":0}}"#,
        "\n",
    );
    let report = replay(trace);
    assert_eq!(report.transitions[2].before.pto_count, 1);
    assert_eq!(report.transitions[2].after.pto_count, 0);
    assert_eq!(
        report.transitions[2].outcome,
        EventOutcome::AppliedWithDiagnostic
    );
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::PtoCountReset));
    assert_eq!(report.transitions[3].outcome, EventOutcome::Applied);
}

#[test]
fn ack_validation_is_space_local_and_does_not_expand_hostile_ranges() {
    let trace = concat!(
        r#"{"time_ms":0,"connection_id":"spaces","event":{"type":"packet_sent","space":"initial","packet_number":1}}"#,
        "\n",
        r#"{"time_ms":1,"connection_id":"spaces","event":{"type":"packet_sent","space":"application_data","packet_number":1}}"#,
        "\n",
        r#"{"time_ms":2,"connection_id":"spaces","event":{"type":"ack_received","space":"initial","ranges":[{"start":1,"end":1}]}}"#,
        "\n",
        r#"{"time_ms":3,"connection_id":"spaces","event":{"type":"ack_received","space":"application_data","ranges":[{"start":0,"end":4611686018427387903}]}}"#,
        "\n",
        r#"{"time_ms":4,"connection_id":"spaces","event":{"type":"ack_received","space":"application_data","ranges":[{"start":2,"end":1}]}}"#,
        "\n",
        r#"{"time_ms":5,"connection_id":"spaces","event":{"type":"ack_received","space":"application_data","ranges":[{"start":1,"end":1},{"start":3,"end":3},{"start":5,"end":5}]}}"#,
        "\n",
    );
    let limits = AnalysisLimits {
        max_ack_ranges: 2,
        ..AnalysisLimits::default()
    };
    let report = analyze_jsonl(Cursor::new(trace), limits).expect("trace is readable");
    let summary = &report.connections["spaces"];
    assert_eq!(
        summary.spaces[&PacketNumberSpace::Initial].acknowledged_packets,
        1
    );
    assert_eq!(
        summary.spaces[&PacketNumberSpace::ApplicationData].acknowledged_packets,
        0
    );
    assert_eq!(
        summary.spaces[&PacketNumberSpace::ApplicationData].outstanding_packets,
        1
    );
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.code == DiagnosticCode::AcknowledgedUnsentPacket }));
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::InvalidAckRanges)
            .count(),
        1
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::AckRangeLimitExceeded)
            .count(),
        1
    );
}

#[test]
fn oversized_and_malformed_records_are_bounded_and_reported() {
    let limits = AnalysisLimits {
        max_line_bytes: 96,
        ..AnalysisLimits::default()
    };
    let input = format!("{}\n{{not-json}}\n", "x".repeat(512));
    let report = analyze_jsonl(Cursor::new(input), limits).expect("trace is readable");
    assert_eq!(report.rejected_events, 2);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::OversizedRecord));
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::MalformedRecord));
}
