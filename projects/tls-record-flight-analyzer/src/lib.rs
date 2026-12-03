use serde::Serialize;
use std::fmt;

const RECORD_HEADER_LEN: usize = 5;
const HANDSHAKE_HEADER_LEN: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

impl Direction {
    fn index(self) -> usize {
        match self {
            Self::ClientToServer => 0,
            Self::ServerToClient => 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_record_size: usize,
    pub max_message_size: usize,
    pub max_total_input: usize,
    pub max_record_count: usize,
    pub max_handshake_message_count: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_record_size: 18_432,
            max_message_size: 1_048_576,
            max_total_input: 67_108_864,
            max_record_count: 100_000,
            max_handshake_message_count: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnalyzeError {
    RecordTooLarge { length: usize, limit: usize },
    MessageTooLarge { length: usize, limit: usize },
    RecordCountExceeded { limit: usize },
    HandshakeMessageCountExceeded { limit: usize },
    TotalInputTooLarge { attempted: usize, limit: usize },
    InputLengthOverflow,
    AlreadyFinished,
    Failed,
}

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecordTooLarge { length, limit } => {
                write!(f, "record payload length {length} exceeds limit {limit}")
            }
            Self::MessageTooLarge { length, limit } => {
                write!(f, "handshake message length {length} exceeds limit {limit}")
            }
            Self::RecordCountExceeded { limit } => {
                write!(f, "record count exceeds limit {limit}")
            }
            Self::HandshakeMessageCountExceeded { limit } => {
                write!(f, "handshake message count exceeds limit {limit}")
            }
            Self::TotalInputTooLarge { attempted, limit } => {
                write!(f, "total input length {attempted} exceeds limit {limit}")
            }
            Self::InputLengthOverflow => f.write_str("input length overflow"),
            Self::AlreadyFinished => f.write_str("analyzer has already been finished"),
            Self::Failed => f.write_str("analyzer cannot continue after an earlier analysis error"),
        }
    }
}

impl std::error::Error for AnalyzeError {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RecordSummary {
    pub direction: Direction,
    pub index: usize,
    /// Byte offset of the five-byte record header within this direction's stream.
    pub offset: usize,
    pub content_type: u8,
    pub version: u16,
    pub length: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HandshakeMessage {
    pub index: usize,
    pub message_type: u8,
    pub name: String,
    /// Handshake body length, excluding the four-byte handshake header.
    pub length: usize,
    pub record_count: usize,
    pub fragmented: bool,
    pub record_start: usize,
    pub record_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FlightSummary {
    pub index: usize,
    pub direction: Direction,
    pub messages: Vec<HandshakeMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DirectionSummary {
    pub direction: Direction,
    pub record_count: usize,
    pub payload_bytes: usize,
    pub max_record_size: usize,
    pub handshake_message_count: usize,
    pub fragmented_handshake_messages: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub direction: Option<Direction>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnalysisSummary {
    pub total_input_bytes: usize,
    pub records: Vec<RecordSummary>,
    pub flights: Vec<FlightSummary>,
    pub direction_summaries: Vec<DirectionSummary>,
    pub diagnostics: Vec<Diagnostic>,
}

impl AnalysisSummary {
    fn new() -> Self {
        Self {
            total_input_bytes: 0,
            records: Vec::new(),
            flights: Vec::new(),
            direction_summaries: vec![
                DirectionSummary {
                    direction: Direction::ClientToServer,
                    record_count: 0,
                    payload_bytes: 0,
                    max_record_size: 0,
                    handshake_message_count: 0,
                    fragmented_handshake_messages: 0,
                },
                DirectionSummary {
                    direction: Direction::ServerToClient,
                    record_count: 0,
                    payload_bytes: 0,
                    max_record_size: 0,
                    handshake_message_count: 0,
                    fragmented_handshake_messages: 0,
                },
            ],
            diagnostics: Vec::new(),
        }
    }

    fn direction_mut(&mut self, direction: Direction) -> &mut DirectionSummary {
        &mut self.direction_summaries[direction.index()]
    }
}

#[derive(Clone, Debug)]
struct Record {
    content_type: u8,
    version: u16,
    payload: Vec<u8>,
}

/// Incremental TLS record framing. TLS 1.0 through TLS 1.3 use the same
/// five-byte record header; the version is retained but deliberately not
/// restricted because captures can contain legacy or compatibility values.
struct RecordDecoder {
    buffer: Vec<u8>,
    max_record_size: usize,
    next_index: usize,
    next_offset: usize,
}

impl RecordDecoder {
    fn new(max_record_size: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_record_size: max_record_size.min(u16::MAX as usize),
            next_index: 1,
            next_offset: 0,
        }
    }

    fn feed(
        &mut self,
        input: &[u8],
        existing_records: usize,
        record_count_limit: usize,
    ) -> Result<Vec<(usize, usize, Record)>, AnalyzeError> {
        let mut records = Vec::new();
        let mut offset = 0;

        while offset < input.len() {
            if self.buffer.is_empty() && input.len() - offset >= RECORD_HEADER_LEN {
                let header = &input[offset..offset + RECORD_HEADER_LEN];
                let length = record_payload_len(header);
                self.check_record_size(length)?;
                let total = RECORD_HEADER_LEN + length;
                if input.len() - offset >= total {
                    if existing_records.saturating_add(records.len()) >= record_count_limit {
                        return Err(AnalyzeError::RecordCountExceeded {
                            limit: record_count_limit,
                        });
                    }
                    let record = parse_record(&input[offset..offset + total]);
                    let index = self.take_index();
                    let record_offset = self.take_offset(total);
                    records.push((index, record_offset, record));
                    offset += total;
                    continue;
                }
                self.buffer.extend_from_slice(&input[offset..]);
                break;
            }

            if self.buffer.len() < RECORD_HEADER_LEN {
                let needed = RECORD_HEADER_LEN - self.buffer.len();
                let take = needed.min(input.len() - offset);
                self.buffer.extend_from_slice(&input[offset..offset + take]);
                offset += take;
                if self.buffer.len() < RECORD_HEADER_LEN {
                    break;
                }
                let length = record_payload_len(&self.buffer);
                self.check_record_size(length)?;
            }

            let total = RECORD_HEADER_LEN + record_payload_len(&self.buffer);
            let needed = total - self.buffer.len();
            let take = needed.min(input.len() - offset);
            self.buffer.extend_from_slice(&input[offset..offset + take]);
            offset += take;
            if self.buffer.len() < total {
                break;
            }
            if existing_records.saturating_add(records.len()) >= record_count_limit {
                return Err(AnalyzeError::RecordCountExceeded {
                    limit: record_count_limit,
                });
            }
            let record = parse_record(&self.buffer);
            self.buffer.clear();
            let index = self.take_index();
            let record_offset = self.take_offset(total);
            records.push((index, record_offset, record));
        }

        Ok(records)
    }

    fn check_record_size(&self, length: usize) -> Result<(), AnalyzeError> {
        if length > self.max_record_size {
            return Err(AnalyzeError::RecordTooLarge {
                length,
                limit: self.max_record_size,
            });
        }
        Ok(())
    }

    fn take_index(&mut self) -> usize {
        let index = self.next_index;
        self.next_index += 1;
        index
    }

    fn take_offset(&mut self, record_len: usize) -> usize {
        let offset = self.next_offset;
        self.next_offset += record_len;
        offset
    }

    fn pending_len(&self) -> usize {
        self.buffer.len()
    }

    fn pending_expected_len(&self) -> Option<usize> {
        (self.buffer.len() >= RECORD_HEADER_LEN)
            .then(|| RECORD_HEADER_LEN + record_payload_len(&self.buffer))
    }
}

fn record_payload_len(header: &[u8]) -> usize {
    u16::from_be_bytes([header[3], header[4]]) as usize
}

fn parse_record(frame: &[u8]) -> Record {
    Record {
        content_type: frame[0],
        version: u16::from_be_bytes([frame[1], frame[2]]),
        payload: frame[RECORD_HEADER_LEN..].to_vec(),
    }
}

#[derive(Default)]
struct HandshakeAssembler {
    buffer: Vec<u8>,
    expected_total: Option<usize>,
    record_indices: Vec<usize>,
}

impl HandshakeAssembler {
    fn feed(
        &mut self,
        record_index: usize,
        input: &[u8],
        max_message_size: usize,
        existing_message_count: usize,
        message_count_limit: usize,
    ) -> Result<Vec<PendingMessage>, AnalyzeError> {
        let mut messages = Vec::new();
        let mut offset = 0;

        while offset < input.len() {
            let needed = self
                .expected_total
                .unwrap_or(HANDSHAKE_HEADER_LEN)
                .saturating_sub(self.buffer.len());
            let take = needed.min(input.len() - offset);
            if take == 0 {
                // A complete zero-length message is emitted before consuming more bytes.
                if let Some(message) = self.take_complete_message() {
                    if existing_message_count.saturating_add(messages.len()) >= message_count_limit
                    {
                        return Err(AnalyzeError::HandshakeMessageCountExceeded {
                            limit: message_count_limit,
                        });
                    }
                    messages.push(message);
                    continue;
                }
                break;
            }

            self.note_record(record_index);
            self.buffer.extend_from_slice(&input[offset..offset + take]);
            offset += take;

            if self.expected_total.is_none() && self.buffer.len() == HANDSHAKE_HEADER_LEN {
                let body_len = ((self.buffer[1] as usize) << 16)
                    | ((self.buffer[2] as usize) << 8)
                    | self.buffer[3] as usize;
                if body_len > max_message_size {
                    return Err(AnalyzeError::MessageTooLarge {
                        length: body_len,
                        limit: max_message_size,
                    });
                }
                self.expected_total = Some(HANDSHAKE_HEADER_LEN + body_len);
            }

            if self
                .expected_total
                .is_some_and(|expected| self.buffer.len() == expected)
            {
                if let Some(message) = self.take_complete_message() {
                    if existing_message_count.saturating_add(messages.len()) >= message_count_limit
                    {
                        return Err(AnalyzeError::HandshakeMessageCountExceeded {
                            limit: message_count_limit,
                        });
                    }
                    messages.push(message);
                }
            }
        }

        // A complete zero-body handshake message may have been left after the
        // header when the input ends exactly at that boundary.
        if let Some(message) = self.take_complete_message() {
            if existing_message_count.saturating_add(messages.len()) >= message_count_limit {
                return Err(AnalyzeError::HandshakeMessageCountExceeded {
                    limit: message_count_limit,
                });
            }
            messages.push(message);
        }
        Ok(messages)
    }

    fn note_record(&mut self, index: usize) {
        if self.record_indices.last().copied() != Some(index) {
            self.record_indices.push(index);
        }
    }

    fn take_complete_message(&mut self) -> Option<PendingMessage> {
        if self.expected_total != Some(self.buffer.len()) || self.buffer.len() < 4 {
            return None;
        }
        let message_type = self.buffer[0];
        let length = ((self.buffer[1] as usize) << 16)
            | ((self.buffer[2] as usize) << 8)
            | self.buffer[3] as usize;
        let record_start = *self.record_indices.first()?;
        let record_end = *self.record_indices.last()?;
        let record_count = self.record_indices.len();
        self.buffer.clear();
        self.expected_total = None;
        self.record_indices.clear();
        Some(PendingMessage {
            message_type,
            length,
            record_count,
            record_start,
            record_end,
        })
    }

    fn pending(&self) -> (usize, Option<usize>) {
        (self.buffer.len(), self.expected_total)
    }

    fn reset(&mut self) {
        self.buffer.clear();
        self.expected_total = None;
        self.record_indices.clear();
    }
}

struct PendingMessage {
    message_type: u8,
    length: usize,
    record_count: usize,
    record_start: usize,
    record_end: usize,
}

struct DirectionState {
    records: RecordDecoder,
    handshake: HandshakeAssembler,
}

impl DirectionState {
    fn new(max_record_size: usize) -> Self {
        Self {
            records: RecordDecoder::new(max_record_size),
            handshake: HandshakeAssembler::default(),
        }
    }
}

/// Stateful analyzer for one captured bidirectional byte stream. Call `feed`
/// in capture order and pass each chunk's direction; each direction retains
/// its own partial record and handshake state.
pub struct Analyzer {
    limits: Limits,
    directions: [DirectionState; 2],
    summary: AnalysisSummary,
    current_flight_direction: Option<Direction>,
    next_message_index: usize,
    failed_direction: Option<Direction>,
    finished: bool,
}

impl Analyzer {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            directions: [
                DirectionState::new(limits.max_record_size),
                DirectionState::new(limits.max_record_size),
            ],
            summary: AnalysisSummary::new(),
            current_flight_direction: None,
            next_message_index: 1,
            failed_direction: None,
            finished: false,
        }
    }

    pub fn feed(&mut self, direction: Direction, bytes: &[u8]) -> Result<(), AnalyzeError> {
        if self.finished {
            return Err(AnalyzeError::AlreadyFinished);
        }
        if self.failed_direction.is_some() {
            return Err(AnalyzeError::Failed);
        }
        let attempted = self
            .summary
            .total_input_bytes
            .checked_add(bytes.len())
            .ok_or(AnalyzeError::InputLengthOverflow)?;
        if attempted > self.limits.max_total_input {
            return Err(AnalyzeError::TotalInputTooLarge {
                attempted,
                limit: self.limits.max_total_input,
            });
        }
        self.summary.total_input_bytes = attempted;

        let records = match self.directions[direction.index()].records.feed(
            bytes,
            self.summary.records.len(),
            self.limits.max_record_count,
        ) {
            Ok(records) => records,
            Err(error) => {
                self.abort(direction, &error);
                return Err(error);
            }
        };
        for (index, offset, record) in records {
            if let Err(error) = self.process_record(direction, index, offset, record) {
                self.abort(direction, &error);
                return Err(error);
            }
        }
        Ok(())
    }

    fn abort(&mut self, direction: Direction, error: &AnalyzeError) {
        self.failed_direction = Some(direction);
        self.summary.diagnostics.push(Diagnostic {
            kind: "analysis_aborted".into(),
            direction: Some(direction),
            message: format!("analysis stopped after an error: {error}"),
        });
    }

    fn process_record(
        &mut self,
        direction: Direction,
        index: usize,
        offset: usize,
        record: Record,
    ) -> Result<(), AnalyzeError> {
        if self.current_flight_direction != Some(direction) {
            self.current_flight_direction = None;
        }

        self.summary.records.push(RecordSummary {
            direction,
            index,
            offset,
            content_type: record.content_type,
            version: record.version,
            length: record.payload.len(),
        });
        {
            let summary = self.summary.direction_mut(direction);
            summary.record_count += 1;
            summary.payload_bytes += record.payload.len();
            summary.max_record_size = summary.max_record_size.max(record.payload.len());
        }

        if record.content_type != 22 {
            let (buffered, _) = self.directions[direction.index()].handshake.pending();
            if buffered > 0 {
                self.directions[direction.index()].handshake.reset();
                self.summary.diagnostics.push(Diagnostic {
                    kind: "interrupted_handshake".into(),
                    direction: Some(direction),
                    message: format!(
                        "pending handshake message was interrupted by TLS content type {} after {buffered} bytes",
                        record.content_type
                    ),
                });
            }
        }

        if !matches!(record.content_type, 20..=24) {
            self.summary.diagnostics.push(Diagnostic {
                kind: "unknown_content_type".into(),
                direction: Some(direction),
                message: format!("unknown TLS content type {}", record.content_type),
            });
        }

        if record.content_type == 22 {
            let existing_message_count = self.next_message_index.saturating_sub(1);
            let messages = self.directions[direction.index()].handshake.feed(
                index,
                &record.payload,
                self.limits.max_message_size,
                existing_message_count,
                self.limits.max_handshake_message_count,
            )?;
            for pending in messages {
                self.record_handshake_message(direction, pending);
            }
        }
        Ok(())
    }

    fn record_handshake_message(&mut self, direction: Direction, pending: PendingMessage) {
        let name = handshake_name(pending.message_type);
        if name.starts_with("unknown_") {
            self.summary.diagnostics.push(Diagnostic {
                kind: "unknown_handshake_message".into(),
                direction: Some(direction),
                message: format!("unknown handshake message type {}", pending.message_type),
            });
        }
        let message = HandshakeMessage {
            index: self.next_message_index,
            message_type: pending.message_type,
            name,
            length: pending.length,
            record_count: pending.record_count,
            fragmented: pending.record_count > 1,
            record_start: pending.record_start,
            record_end: pending.record_end,
        };
        self.next_message_index += 1;
        {
            let summary = self.summary.direction_mut(direction);
            summary.handshake_message_count += 1;
            if message.fragmented {
                summary.fragmented_handshake_messages += 1;
            }
        }

        if self.current_flight_direction == Some(direction) {
            let flight = self
                .summary
                .flights
                .last_mut()
                .expect("current flight exists after a message was recorded");
            flight.messages.push(message);
        } else {
            let index = self.summary.flights.len() + 1;
            self.summary.flights.push(FlightSummary {
                index,
                direction,
                messages: vec![message],
            });
        }
        self.current_flight_direction = Some(direction);
    }

    /// Finish both directions and return a stable snapshot. Partial records
    /// and handshake messages become diagnostics; calling this twice does not
    /// duplicate them.
    pub fn finish(&mut self) -> AnalysisSummary {
        if !self.finished {
            for direction in [Direction::ClientToServer, Direction::ServerToClient] {
                if self.failed_direction == Some(direction) {
                    continue;
                }
                let state = &self.directions[direction.index()];
                let pending_len = state.records.pending_len();
                if pending_len > 0 {
                    let expected = state.records.pending_expected_len();
                    let message = match expected {
                        Some(total) => format!(
                            "incomplete TLS record at offset {}: received {pending_len} of {total} bytes",
                            state.records.next_offset
                        ),
                        None => format!(
                            "incomplete TLS record header at offset {}: received {pending_len} of {RECORD_HEADER_LEN} bytes",
                            state.records.next_offset
                        ),
                    };
                    self.summary.diagnostics.push(Diagnostic {
                        kind: "truncated_record".into(),
                        direction: Some(direction),
                        message,
                    });
                }

                let (buffered, expected) = state.handshake.pending();
                if buffered > 0 {
                    let message = if buffered < HANDSHAKE_HEADER_LEN {
                        format!(
                            "incomplete handshake header: received {buffered} of {HANDSHAKE_HEADER_LEN} bytes"
                        )
                    } else {
                        let expected_body = expected.unwrap_or(buffered).saturating_sub(4);
                        format!(
                            "incomplete handshake message body: received {} of {expected_body} bytes",
                            buffered - HANDSHAKE_HEADER_LEN
                        )
                    };
                    self.summary.diagnostics.push(Diagnostic {
                        kind: "truncated_handshake".into(),
                        direction: Some(direction),
                        message,
                    });
                }
            }
            self.finished = true;
        }
        self.summary.clone()
    }
}

fn handshake_name(message_type: u8) -> String {
    let name = match message_type {
        0 => "hello_request",
        1 => "client_hello",
        2 => "server_hello",
        3 => "hello_verify_request",
        4 => "new_session_ticket",
        5 => "end_of_early_data",
        8 => "encrypted_extensions",
        11 => "certificate",
        12 => "server_key_exchange",
        13 => "certificate_request",
        14 => "server_hello_done",
        15 => "certificate_verify",
        16 => "client_key_exchange",
        20 => "finished",
        21 => "certificate_url",
        22 => "certificate_status",
        23 => "supplemental_data",
        24 => "key_update",
        25 => "compressed_certificate",
        254 => "message_hash",
        _ => return format!("unknown_{message_type}"),
    };
    name.into()
}
