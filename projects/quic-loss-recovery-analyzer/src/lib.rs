use std::collections::BTreeMap;
use std::io::{self, BufRead};

use serde::{Deserialize, Serialize};

const MAX_QUIC_PACKET_NUMBER: u64 = (1_u64 << 62) - 1;

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PacketNumberSpace {
    Initial,
    Handshake,
    ApplicationData,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRecord {
    pub time_ms: u64,
    pub connection_id: String,
    pub event: Event,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    PacketSent {
        space: PacketNumberSpace,
        packet_number: u64,
        #[serde(default)]
        bytes: u64,
        #[serde(default = "default_true")]
        ack_eliciting: bool,
        #[serde(default)]
        retransmission_of: Option<u64>,
    },
    AckReceived {
        space: PacketNumberSpace,
        ranges: Vec<AckRange>,
        #[serde(default)]
        ack_delay_ms: u64,
    },
    PacketLost {
        space: PacketNumberSpace,
        packet_number: u64,
    },
    TimerUpdate {
        space: PacketNumberSpace,
        deadline_ms: Option<u64>,
        pto_count: u32,
    },
    PtoProbe {
        space: PacketNumberSpace,
        packet_number: u64,
        #[serde(default)]
        bytes: u64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AckRange {
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug)]
pub struct AnalysisLimits {
    pub max_line_bytes: usize,
    pub max_events: usize,
    pub max_connections: usize,
    pub max_packets: usize,
    pub max_ack_ranges: usize,
    pub max_diagnostics: usize,
}

impl Default for AnalysisLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1024 * 1024,
            max_events: 100_000,
            max_connections: 1_024,
            max_packets: 100_000,
            max_ack_ranges: 256,
            max_diagnostics: 20_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    MalformedRecord,
    OversizedRecord,
    EventLimitReached,
    ConnectionLimitReached,
    PacketLimitReached,
    DiagnosticLimitReached,
    InvalidConnectionId,
    NonMonotonicTime,
    InvalidPacketNumber,
    DuplicatePacketNumber,
    PacketNumberOutOfOrder,
    AckRangeLimitExceeded,
    InvalidAckRanges,
    AcknowledgedUnsentPacket,
    DuplicateAcknowledgment,
    LossForUnknownPacket,
    DuplicateLossDeclaration,
    LossAfterAcknowledgment,
    SpuriousLossCandidate,
    UnknownRetransmissionParent,
    RetransmissionAfterAcknowledgment,
    PtoEscalation,
    PtoCountReset,
    ContradictoryPtoCount,
    PtoProbeWithoutArmedTimer,
    PtoProbeBeforeDeadline,
    UnacknowledgedPacketsRetained,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub line_number: Option<usize>,
    pub connection_id: Option<String>,
    pub space: Option<PacketNumberSpace>,
    pub code: DiagnosticCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventOutcome {
    Applied,
    AppliedWithDiagnostic,
    Rejected,
}

#[derive(Clone, Debug, Serialize)]
pub struct StateTransition {
    pub event_index: usize,
    pub line_number: Option<usize>,
    pub time_ms: u64,
    pub connection_id: String,
    pub space: PacketNumberSpace,
    pub event_kind: &'static str,
    pub outcome: EventOutcome,
    pub before: SpaceSnapshot,
    pub after: SpaceSnapshot,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SpaceSnapshot {
    pub sent_packets: usize,
    pub acknowledged_packets: usize,
    pub loss_declarations: usize,
    pub spurious_loss_candidates: usize,
    pub outstanding_packets: usize,
    pub outstanding_bytes: u64,
    pub lost_unacknowledged_packets: usize,
    pub retained_unacknowledged_packets: usize,
    pub retained_unacknowledged_bytes: u64,
    pub pto_probes: usize,
    pub retransmissions: usize,
    pub retransmissions_of_unresolved_packets: usize,
    pub timer_deadline_ms: Option<u64>,
    pub pto_count: u32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectionSummary {
    pub sent_packets: usize,
    pub acknowledged_packets: usize,
    pub loss_declarations: usize,
    pub spurious_loss_candidates: usize,
    pub outstanding_packets: usize,
    pub outstanding_bytes: u64,
    pub lost_unacknowledged_packets: usize,
    pub retained_unacknowledged_packets: usize,
    pub retained_unacknowledged_bytes: u64,
    pub pto_probes: usize,
    pub retransmissions: usize,
    pub retransmissions_of_unresolved_packets: usize,
    pub spaces: BTreeMap<PacketNumberSpace, SpaceSnapshot>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AnalysisReport {
    pub input_records: usize,
    pub processed_events: usize,
    pub rejected_events: usize,
    pub diagnostic_count: usize,
    pub diagnostics_dropped: usize,
    pub connections: BTreeMap<String, ConnectionSummary>,
    pub transitions: Vec<StateTransition>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PacketStatus {
    InFlight,
    Lost,
    Acknowledged,
}

#[derive(Clone, Debug)]
struct PacketRecord {
    status: PacketStatus,
    bytes: u64,
    ack_eliciting: bool,
    retransmission_of: Option<u64>,
}

#[derive(Default)]
struct SpaceState {
    packets: BTreeMap<u64, PacketRecord>,
    // Consecutive sent packet numbers are coalesced for bounded ACK membership checks.
    sent_segments: Vec<(u64, u64)>,
    largest_sent: Option<u64>,
    loss_declarations: usize,
    spurious_loss_candidates: usize,
    pto_probes: usize,
    retransmissions: usize,
    timer_deadline_ms: Option<u64>,
    pto_count: u32,
    ack_eliciting_ack_since_timer: bool,
}

#[derive(Default)]
struct ConnectionState {
    spaces: BTreeMap<PacketNumberSpace, SpaceState>,
    last_time_ms: Option<u64>,
}

struct Analyzer {
    limits: AnalysisLimits,
    report: AnalysisReport,
    states: BTreeMap<String, ConnectionState>,
    retained_packets: usize,
    event_index: usize,
}

impl Analyzer {
    fn new(limits: AnalysisLimits) -> Self {
        Self {
            limits,
            report: AnalysisReport::default(),
            states: BTreeMap::new(),
            retained_packets: 0,
            event_index: 0,
        }
    }

    fn diagnose(
        &mut self,
        line_number: Option<usize>,
        connection_id: Option<&str>,
        space: Option<PacketNumberSpace>,
        code: DiagnosticCode,
        message: impl Into<String>,
    ) {
        if self.report.diagnostics.len() < self.limits.max_diagnostics {
            self.report.diagnostics.push(Diagnostic {
                line_number,
                connection_id: connection_id.map(str::to_owned),
                space,
                code,
                message: message.into(),
            });
        } else {
            self.report.diagnostics_dropped += 1;
        }
    }

    fn process(&mut self, record: TraceRecord, line_number: Option<usize>) {
        self.event_index += 1;
        self.report.processed_events += 1;
        let TraceRecord {
            time_ms,
            connection_id,
            event,
        } = record;
        let (space, event_kind) = event.identity();

        if connection_id.is_empty()
            || connection_id.len() > 256
            || connection_id.chars().any(char::is_control)
        {
            self.report.rejected_events += 1;
            self.diagnose(
                line_number,
                Some(&connection_id),
                Some(space),
                DiagnosticCode::InvalidConnectionId,
                "connection_id must be non-empty, at most 256 bytes, and contain no control characters",
            );
            return;
        }
        if !self.states.contains_key(&connection_id)
            && self.states.len() >= self.limits.max_connections
        {
            self.report.rejected_events += 1;
            self.diagnose(
                line_number,
                Some(&connection_id),
                Some(space),
                DiagnosticCode::ConnectionLimitReached,
                format!("connection limit {} reached", self.limits.max_connections),
            );
            return;
        }

        let mut connection = self.states.remove(&connection_id).unwrap_or_default();
        let time_went_backwards = connection
            .last_time_ms
            .is_some_and(|last_time| time_ms < last_time);
        connection.last_time_ms = Some(
            connection
                .last_time_ms
                .map_or(time_ms, |last_time| last_time.max(time_ms)),
        );
        let state = connection.spaces.entry(space).or_default();
        let before = state.snapshot();
        let diagnostic_count_before =
            self.report.diagnostics.len() + self.report.diagnostics_dropped;

        if time_went_backwards {
            self.diagnose(
                line_number,
                Some(&connection_id),
                Some(space),
                DiagnosticCode::NonMonotonicTime,
                format!("event time {time_ms} ms precedes the prior connection event"),
            );
        }

        let mut outcome = if time_went_backwards {
            EventOutcome::AppliedWithDiagnostic
        } else {
            EventOutcome::Applied
        };
        let result = match event {
            Event::PacketSent {
                packet_number,
                bytes,
                ack_eliciting,
                retransmission_of,
                ..
            } => self.add_packet(
                state,
                &connection_id,
                space,
                packet_number,
                bytes,
                ack_eliciting,
                retransmission_of,
                line_number,
            ),
            Event::AckReceived { ranges, .. } => {
                self.acknowledge(state, &connection_id, space, &ranges, line_number)
            }
            Event::PacketLost { packet_number, .. } => {
                self.declare_loss(state, &connection_id, space, packet_number, line_number)
            }
            Event::TimerUpdate {
                deadline_ms,
                pto_count,
                ..
            } => self.update_timer(
                state,
                &connection_id,
                space,
                time_ms,
                deadline_ms,
                pto_count,
                line_number,
            ),
            Event::PtoProbe {
                packet_number,
                bytes,
                ..
            } => {
                let mut result = self.add_packet(
                    state,
                    &connection_id,
                    space,
                    packet_number,
                    bytes,
                    true,
                    None,
                    line_number,
                );
                if result != EventOutcome::Rejected {
                    state.pto_probes += 1;
                    if state.timer_deadline_ms.is_none() {
                        self.diagnose(
                            line_number,
                            Some(&connection_id),
                            Some(space),
                            DiagnosticCode::PtoProbeWithoutArmedTimer,
                            "PTO probe observed while no PTO deadline is armed",
                        );
                    } else if state
                        .timer_deadline_ms
                        .is_some_and(|deadline| time_ms < deadline)
                    {
                        self.diagnose(
                            line_number,
                            Some(&connection_id),
                            Some(space),
                            DiagnosticCode::PtoProbeBeforeDeadline,
                            "PTO probe time precedes the currently recorded deadline",
                        );
                    }
                    if self.report.diagnostics.len() + self.report.diagnostics_dropped
                        > diagnostic_count_before
                    {
                        result = EventOutcome::AppliedWithDiagnostic;
                    }
                }
                result
            }
        };
        if result == EventOutcome::Rejected {
            self.report.rejected_events += 1;
            outcome = EventOutcome::Rejected;
        } else if result == EventOutcome::AppliedWithDiagnostic
            || self.report.diagnostics.len() + self.report.diagnostics_dropped
                > diagnostic_count_before
        {
            outcome = EventOutcome::AppliedWithDiagnostic;
        }

        let after = state.snapshot();
        self.states.insert(connection_id.clone(), connection);
        self.report.transitions.push(StateTransition {
            event_index: self.event_index,
            line_number,
            time_ms,
            connection_id,
            space,
            event_kind,
            outcome,
            before,
            after,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn add_packet(
        &mut self,
        state: &mut SpaceState,
        connection_id: &str,
        space: PacketNumberSpace,
        packet_number: u64,
        bytes: u64,
        ack_eliciting: bool,
        retransmission_of: Option<u64>,
        line_number: Option<usize>,
    ) -> EventOutcome {
        if packet_number > MAX_QUIC_PACKET_NUMBER {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::InvalidPacketNumber,
                format!("packet number {packet_number} exceeds QUIC's 62-bit limit"),
            );
            return EventOutcome::Rejected;
        }
        if state.packets.contains_key(&packet_number) {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::DuplicatePacketNumber,
                format!("packet number {packet_number} was sent more than once in this space"),
            );
            return EventOutcome::Rejected;
        }
        if state
            .largest_sent
            .is_some_and(|largest| packet_number <= largest)
        {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::PacketNumberOutOfOrder,
                format!("packet number {packet_number} does not increase beyond the largest sent number"),
            );
            return EventOutcome::Rejected;
        }
        if self.retained_packets >= self.limits.max_packets {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::PacketLimitReached,
                format!("retained packet limit {} reached", self.limits.max_packets),
            );
            return EventOutcome::Rejected;
        }

        let mut had_diagnostic = false;
        if let Some(parent_number) = retransmission_of {
            match state
                .packets
                .get(&parent_number)
                .map(|packet| packet.status)
            {
                None => {
                    self.diagnose(
                        line_number,
                        Some(connection_id),
                        Some(space),
                        DiagnosticCode::UnknownRetransmissionParent,
                        format!("retransmission references unknown packet {parent_number}"),
                    );
                    had_diagnostic = true;
                }
                Some(PacketStatus::Acknowledged) => {
                    self.diagnose(
                        line_number,
                        Some(connection_id),
                        Some(space),
                        DiagnosticCode::RetransmissionAfterAcknowledgment,
                        format!("packet {packet_number} retransmits already acknowledged packet {parent_number}"),
                    );
                    had_diagnostic = true;
                }
                Some(PacketStatus::InFlight | PacketStatus::Lost) => {}
            }
            state.retransmissions += 1;
        }

        if let Some((_, segment_end)) = state.sent_segments.last_mut() {
            if segment_end.checked_add(1) == Some(packet_number) {
                *segment_end = packet_number;
            } else {
                state.sent_segments.push((packet_number, packet_number));
            }
        } else {
            state.sent_segments.push((packet_number, packet_number));
        }
        state.largest_sent = Some(packet_number);
        state.packets.insert(
            packet_number,
            PacketRecord {
                status: PacketStatus::InFlight,
                bytes,
                ack_eliciting,
                retransmission_of,
            },
        );
        self.retained_packets += 1;
        if had_diagnostic {
            EventOutcome::AppliedWithDiagnostic
        } else {
            EventOutcome::Applied
        }
    }

    fn acknowledge(
        &mut self,
        state: &mut SpaceState,
        connection_id: &str,
        space: PacketNumberSpace,
        ranges: &[AckRange],
        line_number: Option<usize>,
    ) -> EventOutcome {
        if let Err((code, message)) = validate_ack_ranges(state, ranges, self.limits.max_ack_ranges)
        {
            self.diagnose(line_number, Some(connection_id), Some(space), code, message);
            return EventOutcome::Rejected;
        }

        let mut acknowledged_after_loss = 0;
        let mut duplicate_acknowledgments = 0;
        let mut acknowledged_ack_eliciting = false;
        for range in ranges {
            let packet_numbers: Vec<u64> = state
                .packets
                .range(range.start..=range.end)
                .map(|(&packet_number, _)| packet_number)
                .collect();
            for packet_number in packet_numbers {
                let packet = state
                    .packets
                    .get_mut(&packet_number)
                    .expect("range key was just collected");
                match packet.status {
                    PacketStatus::InFlight | PacketStatus::Lost => {
                        if packet.status == PacketStatus::Lost {
                            acknowledged_after_loss += 1;
                        }
                        acknowledged_ack_eliciting |= packet.ack_eliciting;
                        packet.status = PacketStatus::Acknowledged;
                    }
                    PacketStatus::Acknowledged => duplicate_acknowledgments += 1,
                }
            }
        }

        if acknowledged_after_loss > 0 {
            state.spurious_loss_candidates += acknowledged_after_loss;
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::SpuriousLossCandidate,
                format!("ACK covered {acknowledged_after_loss} packet(s) previously declared lost"),
            );
        }
        if duplicate_acknowledgments > 0 {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::DuplicateAcknowledgment,
                format!("ACK repeated {duplicate_acknowledgments} packet(s) already acknowledged"),
            );
        }
        let pto_count_reset = acknowledged_ack_eliciting && state.pto_count > 0;
        if pto_count_reset {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::PtoCountReset,
                format!(
                    "PTO count reset from {} to 0 after an ack-eliciting ACK",
                    state.pto_count
                ),
            );
        }
        if acknowledged_ack_eliciting {
            state.ack_eliciting_ack_since_timer = true;
            state.pto_count = 0;
        }
        if acknowledged_after_loss > 0 || duplicate_acknowledgments > 0 || pto_count_reset {
            EventOutcome::AppliedWithDiagnostic
        } else {
            EventOutcome::Applied
        }
    }

    fn declare_loss(
        &mut self,
        state: &mut SpaceState,
        connection_id: &str,
        space: PacketNumberSpace,
        packet_number: u64,
        line_number: Option<usize>,
    ) -> EventOutcome {
        match state.packets.get_mut(&packet_number) {
            None => {
                self.diagnose(
                    line_number,
                    Some(connection_id),
                    Some(space),
                    DiagnosticCode::LossForUnknownPacket,
                    format!("loss declaration references unsent packet {packet_number}"),
                );
                EventOutcome::Rejected
            }
            Some(packet) if packet.status == PacketStatus::Acknowledged => {
                self.diagnose(
                    line_number,
                    Some(connection_id),
                    Some(space),
                    DiagnosticCode::LossAfterAcknowledgment,
                    format!("packet {packet_number} was declared lost after acknowledgment"),
                );
                EventOutcome::Rejected
            }
            Some(packet) if packet.status == PacketStatus::Lost => {
                self.diagnose(
                    line_number,
                    Some(connection_id),
                    Some(space),
                    DiagnosticCode::DuplicateLossDeclaration,
                    format!("packet {packet_number} was declared lost more than once"),
                );
                EventOutcome::Rejected
            }
            Some(packet) => {
                packet.status = PacketStatus::Lost;
                state.loss_declarations += 1;
                EventOutcome::Applied
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_timer(
        &mut self,
        state: &mut SpaceState,
        connection_id: &str,
        space: PacketNumberSpace,
        time_ms: u64,
        deadline_ms: Option<u64>,
        pto_count: u32,
        line_number: Option<usize>,
    ) -> EventOutcome {
        if pto_count < state.pto_count && !state.ack_eliciting_ack_since_timer {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::ContradictoryPtoCount,
                format!(
                    "PTO count decreased from {} to {pto_count} without an intervening ACK of an ack-eliciting packet",
                    state.pto_count
                ),
            );
            return EventOutcome::Rejected;
        }

        let previous_count = state.pto_count;
        if pto_count > previous_count {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::PtoEscalation,
                format!("PTO count escalated from {previous_count} to {pto_count} at {time_ms} ms"),
            );
        } else if pto_count < previous_count {
            self.diagnose(
                line_number,
                Some(connection_id),
                Some(space),
                DiagnosticCode::PtoCountReset,
                format!("PTO count reset from {previous_count} to {pto_count} after an ack-eliciting ACK"),
            );
        }
        state.pto_count = pto_count;
        state.timer_deadline_ms = deadline_ms;
        state.ack_eliciting_ack_since_timer = false;
        if pto_count != previous_count {
            EventOutcome::AppliedWithDiagnostic
        } else {
            EventOutcome::Applied
        }
    }

    fn finish(mut self) -> AnalysisReport {
        let mut retained = Vec::new();
        for (connection_id, connection) in &self.states {
            for (&space, state) in &connection.spaces {
                let snapshot = state.snapshot();
                if snapshot.retained_unacknowledged_packets > 0 {
                    retained.push((
                        connection_id.clone(),
                        space,
                        format!(
                            "{} unacknowledged packet(s) remain retained ({} bytes; {} declared lost)",
                            snapshot.retained_unacknowledged_packets,
                            snapshot.retained_unacknowledged_bytes,
                            snapshot.lost_unacknowledged_packets
                        ),
                    ));
                }
            }
        }
        for (connection_id, space, message) in retained {
            self.diagnose(
                None,
                Some(&connection_id),
                Some(space),
                DiagnosticCode::UnacknowledgedPacketsRetained,
                message,
            );
        }

        for (connection_id, connection) in self.states {
            let mut summary = ConnectionSummary::default();
            for (space, state) in connection.spaces {
                let snapshot = state.snapshot();
                summary.sent_packets += snapshot.sent_packets;
                summary.acknowledged_packets += snapshot.acknowledged_packets;
                summary.loss_declarations += snapshot.loss_declarations;
                summary.spurious_loss_candidates += snapshot.spurious_loss_candidates;
                summary.outstanding_packets += snapshot.outstanding_packets;
                summary.outstanding_bytes = summary
                    .outstanding_bytes
                    .saturating_add(snapshot.outstanding_bytes);
                summary.lost_unacknowledged_packets += snapshot.lost_unacknowledged_packets;
                summary.retained_unacknowledged_packets += snapshot.retained_unacknowledged_packets;
                summary.retained_unacknowledged_bytes = summary
                    .retained_unacknowledged_bytes
                    .saturating_add(snapshot.retained_unacknowledged_bytes);
                summary.pto_probes += snapshot.pto_probes;
                summary.retransmissions += snapshot.retransmissions;
                summary.retransmissions_of_unresolved_packets +=
                    snapshot.retransmissions_of_unresolved_packets;
                summary.spaces.insert(space, snapshot);
            }
            self.report.connections.insert(connection_id, summary);
        }
        self.report.diagnostic_count =
            self.report.diagnostics.len() + self.report.diagnostics_dropped;
        self.report
    }
}

impl Event {
    fn identity(&self) -> (PacketNumberSpace, &'static str) {
        match self {
            Event::PacketSent { space, .. } => (*space, "packet_sent"),
            Event::AckReceived { space, .. } => (*space, "ack_received"),
            Event::PacketLost { space, .. } => (*space, "packet_lost"),
            Event::TimerUpdate { space, .. } => (*space, "timer_update"),
            Event::PtoProbe { space, .. } => (*space, "pto_probe"),
        }
    }
}

impl SpaceState {
    fn snapshot(&self) -> SpaceSnapshot {
        let mut snapshot = SpaceSnapshot {
            sent_packets: self.packets.len(),
            loss_declarations: self.loss_declarations,
            spurious_loss_candidates: self.spurious_loss_candidates,
            pto_probes: self.pto_probes,
            retransmissions: self.retransmissions,
            timer_deadline_ms: self.timer_deadline_ms,
            pto_count: self.pto_count,
            ..SpaceSnapshot::default()
        };
        for packet in self.packets.values() {
            match packet.status {
                PacketStatus::InFlight => {
                    snapshot.outstanding_packets += 1;
                    snapshot.outstanding_bytes =
                        snapshot.outstanding_bytes.saturating_add(packet.bytes);
                    snapshot.retained_unacknowledged_packets += 1;
                    snapshot.retained_unacknowledged_bytes = snapshot
                        .retained_unacknowledged_bytes
                        .saturating_add(packet.bytes);
                }
                PacketStatus::Lost => {
                    snapshot.lost_unacknowledged_packets += 1;
                    snapshot.retained_unacknowledged_packets += 1;
                    snapshot.retained_unacknowledged_bytes = snapshot
                        .retained_unacknowledged_bytes
                        .saturating_add(packet.bytes);
                }
                PacketStatus::Acknowledged => snapshot.acknowledged_packets += 1,
            }
        }
        snapshot.retransmissions_of_unresolved_packets = self
            .packets
            .values()
            .filter(|packet| {
                packet.retransmission_of.is_some_and(|packet_number| {
                    self.packets
                        .get(&packet_number)
                        .is_some_and(|parent| parent.status != PacketStatus::Acknowledged)
                })
            })
            .count();
        snapshot
    }
}

fn validate_ack_ranges(
    state: &SpaceState,
    ranges: &[AckRange],
    max_ack_ranges: usize,
) -> Result<(), (DiagnosticCode, String)> {
    if ranges.len() > max_ack_ranges {
        return Err((
            DiagnosticCode::AckRangeLimitExceeded,
            format!(
                "ACK has {} ranges, exceeding configured limit {max_ack_ranges}",
                ranges.len()
            ),
        ));
    }
    if ranges.is_empty() {
        return Err((
            DiagnosticCode::InvalidAckRanges,
            "ACK must contain at least one range".to_owned(),
        ));
    }

    let mut previous_end = None;
    for range in ranges {
        if range.start > range.end || range.end > MAX_QUIC_PACKET_NUMBER {
            return Err((
                DiagnosticCode::InvalidAckRanges,
                format!(
                    "ACK range {}..={} is reversed or outside the 62-bit packet-number space",
                    range.start, range.end
                ),
            ));
        }
        if previous_end.is_some_and(|previous| range.start as u128 <= previous as u128 + 1) {
            return Err((
                DiagnosticCode::InvalidAckRanges,
                "ACK ranges must be ascending, non-overlapping, and separated by a missing packet number".to_owned(),
            ));
        }
        previous_end = Some(range.end);

        let segment_index = state
            .sent_segments
            .partition_point(|(_, segment_end)| *segment_end < range.start);
        let covered =
            state
                .sent_segments
                .get(segment_index)
                .is_some_and(|(segment_start, segment_end)| {
                    *segment_start <= range.start && *segment_end >= range.end
                });
        if !covered {
            return Err((
                DiagnosticCode::AcknowledgedUnsentPacket,
                format!(
                    "ACK range {}..={} includes a packet number not sent in this packet-number space",
                    range.start, range.end
                ),
            ));
        }
    }
    Ok(())
}

/// Reconstructs a trace from bounded JSON Lines input. An oversized record is drained but not
/// buffered or parsed, so a hostile line cannot force allocation beyond `max_line_bytes`.
pub fn analyze_jsonl<R: BufRead>(
    mut reader: R,
    limits: AnalysisLimits,
) -> io::Result<AnalysisReport> {
    let mut analyzer = Analyzer::new(limits.clone());
    let mut line_number = 0;
    while let Some((bytes, oversized)) = read_bounded_line(&mut reader, limits.max_line_bytes)? {
        line_number += 1;
        if bytes.iter().all(u8::is_ascii_whitespace) && !oversized {
            continue;
        }
        if analyzer.report.input_records >= limits.max_events {
            analyzer.diagnose(
                Some(line_number),
                None,
                None,
                DiagnosticCode::EventLimitReached,
                format!(
                    "input event limit {} reached; remaining trace was not read",
                    limits.max_events
                ),
            );
            break;
        }
        analyzer.report.input_records += 1;
        if oversized {
            analyzer.report.rejected_events += 1;
            analyzer.diagnose(
                Some(line_number),
                None,
                None,
                DiagnosticCode::OversizedRecord,
                format!(
                    "record exceeds configured {} byte limit",
                    limits.max_line_bytes
                ),
            );
            continue;
        }
        match serde_json::from_slice::<TraceRecord>(&bytes) {
            Ok(record) => analyzer.process(record, Some(line_number)),
            Err(error) => {
                analyzer.report.rejected_events += 1;
                analyzer.diagnose(
                    Some(line_number),
                    None,
                    None,
                    DiagnosticCode::MalformedRecord,
                    format!("invalid event JSON: {error}"),
                );
            }
        }
    }
    Ok(analyzer.finish())
}

/// Analyzes already decoded records, applying event, connection, packet, ACK-range, and diagnostic
/// bounds in the same way as JSONL ingestion.
pub fn analyze_events<I>(events: I, limits: AnalysisLimits) -> AnalysisReport
where
    I: IntoIterator<Item = TraceRecord>,
{
    let mut analyzer = Analyzer::new(limits.clone());
    let mut iterator = events.into_iter();
    for record_index in 0..limits.max_events {
        let Some(record) = iterator.next() else {
            return analyzer.finish();
        };
        analyzer.report.input_records = record_index + 1;
        analyzer.process(record, None);
    }
    if iterator.next().is_some() {
        analyzer.diagnose(
            None,
            None,
            None,
            DiagnosticCode::EventLimitReached,
            format!(
                "input event limit {} reached; remaining events were not read",
                limits.max_events
            ),
        );
    }
    analyzer.finish()
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_line_bytes: usize,
) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut bytes = Vec::with_capacity(max_line_bytes.min(8 * 1024));
    let mut oversized = false;
    let mut saw_bytes = false;
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return if saw_bytes {
                Ok(Some((bytes, oversized)))
            } else {
                Ok(None)
            };
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let content_length = newline.unwrap_or(buffer.len());
        let copy_length = content_length.min(max_line_bytes.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&buffer[..copy_length]);
        oversized |= copy_length < content_length;
        saw_bytes |= content_length > 0 || newline.is_some();
        let consumed = newline.map_or(content_length, |position| position + 1);
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(Some((bytes, oversized)));
        }
    }
}
