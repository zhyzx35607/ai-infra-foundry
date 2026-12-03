use crate::{Direction, Frame, FrameDecoder, FrameType};
use serde::Serialize;
use std::collections::BTreeMap;

const CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const DEFAULT_WINDOW: i64 = 65_535;
const MAX_WINDOW: i64 = 0x7fff_ffff;
const MAX_HEADER_BLOCK: usize = 64 * 1024;
const FLAG_END_STREAM: u8 = 0x1;
const FLAG_ACK: u8 = 0x1;
const FLAG_END_HEADERS: u8 = 0x4;
const FLAG_PADDED: u8 = 0x8;
const FLAG_PRIORITY: u8 = 0x20;

#[derive(Debug, Clone, Serialize)]
pub struct AnalysisReport {
    pub connection: ConnectionSummary,
    pub frames: Vec<FrameRecord>,
    pub streams: Vec<StreamSummary>,
    pub flow_control: Vec<FlowControlDelta>,
    pub settings: Vec<SettingChange>,
    pub violations: Vec<Violation>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectionSummary {
    pub client_preface_seen: bool,
    pub client_preface_valid: bool,
    pub connection_windows: [i64; 2],
    pub goaway: Vec<GoawaySummary>,
    pub pending_settings_acks: [usize; 2],
    pub effective_settings: [EndpointSettingsSummary; 2],
    pub pending_frame_bytes: [usize; 2],
    pub pending_client_preface_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EndpointSettingsSummary {
    pub endpoint: Direction,
    pub initial_window_size: i64,
    pub max_frame_size: usize,
    pub max_concurrent_streams: Option<u32>,
    pub header_table_size: Option<u32>,
    pub max_header_list_size: Option<u32>,
    pub enable_push: Option<bool>,
    pub enable_connect_protocol: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameRecord {
    pub offset: u64,
    pub direction: Direction,
    pub frame_type: String,
    pub flags: u8,
    pub stream_id: u32,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamSummary {
    pub stream_id: u32,
    pub initiated_by: Direction,
    pub state: StreamState,
    pub data_bytes: [u64; 2],
    pub data_flow_bytes: [u64; 2],
    pub header_block_bytes: [u64; 2],
    pub hpack_bytes: [u64; 2],
    pub send_windows: [i64; 2],
    pub reset_error_code: Option<u32>,
    pub pushed: bool,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamState {
    Open,
    HalfClosedClient,
    HalfClosedServer,
    ReservedRemote,
    Closed,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowControlDelta {
    pub offset: u64,
    pub direction: Direction,
    pub stream_id: Option<u32>,
    pub connection_before: i64,
    pub connection_after: i64,
    pub stream_before: Option<i64>,
    pub stream_after: Option<i64>,
    pub cause: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingChange {
    pub offset: u64,
    pub direction: Direction,
    pub setting_id: u16,
    pub name: String,
    pub value: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Violation {
    pub offset: u64,
    pub direction: Direction,
    pub stream_id: Option<u32>,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub offset: u64,
    pub direction: Direction,
    pub stream_id: Option<u32>,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoawaySummary {
    pub offset: u64,
    pub direction: Direction,
    pub last_stream_id: u32,
    pub error_code: u32,
    pub debug_data_length: usize,
}

#[derive(Debug, Clone)]
pub struct AnalyzerError(pub String);

impl std::fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalyzerError {}

#[derive(Debug, Clone, Copy)]
struct EndpointSettings {
    initial_window_size: i64,
    max_frame_size: usize,
    max_concurrent_streams: Option<u32>,
    header_table_size: Option<u32>,
    max_header_list_size: Option<u32>,
    enable_push: Option<bool>,
    enable_connect_protocol: Option<bool>,
}

impl Default for EndpointSettings {
    fn default() -> Self {
        Self {
            initial_window_size: DEFAULT_WINDOW,
            max_frame_size: 16_384,
            max_concurrent_streams: None,
            header_table_size: None,
            max_header_list_size: None,
            enable_push: None,
            enable_connect_protocol: None,
        }
    }
}

#[derive(Debug, Clone)]
struct Stream {
    initiated_by: Direction,
    closed: [bool; 2],
    reset_error_code: Option<u32>,
    data_bytes: [u64; 2],
    data_flow_bytes: [u64; 2],
    header_block_bytes: [u64; 2],
    hpack_bytes: [u64; 2],
    send_windows: [i64; 2],
    pushed: bool,
    push_headers_received: bool,
}

impl Stream {
    fn new(initiated_by: Direction, settings: &[EndpointSettings; 2], pushed: bool) -> Self {
        Self {
            initiated_by,
            closed: [pushed, false],
            reset_error_code: None,
            data_bytes: [0, 0],
            data_flow_bytes: [0, 0],
            header_block_bytes: [0, 0],
            hpack_bytes: [0, 0],
            // A SETTINGS_INITIAL_WINDOW_SIZE sent by endpoint E controls the
            // send window of the other endpoint.
            send_windows: [
                settings[dir_index(Direction::ServerToClient)].initial_window_size,
                settings[dir_index(Direction::ClientToServer)].initial_window_size,
            ],
            pushed,
            push_headers_received: false,
        }
    }

    fn state(&self) -> StreamState {
        if self.pushed && !self.push_headers_received {
            StreamState::ReservedRemote
        } else if self.reset_error_code.is_some() || self.closed == [true, true] {
            StreamState::Closed
        } else if self.closed[0] {
            StreamState::HalfClosedClient
        } else if self.closed[1] {
            StreamState::HalfClosedServer
        } else if self.pushed {
            StreamState::ReservedRemote
        } else {
            StreamState::Open
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HeaderBlock {
    stream_id: u32,
    stats_stream_id: u32,
    total_bytes: usize,
    truncated: bool,
}

struct WindowSnapshot {
    connection_before: i64,
    connection_after: i64,
    stream_before: Option<i64>,
    stream_after: Option<i64>,
}

pub struct Analyzer {
    decoder: FrameDecoder,
    connection_windows: [i64; 2],
    stream_map: BTreeMap<u32, Stream>,
    settings: [EndpointSettings; 2],
    last_initiated_stream: [u32; 2],
    pending_settings_acks: [usize; 2],
    header_blocks: [Option<HeaderBlock>; 2],
    preface_prefix: Vec<u8>,
    preface_decided: bool,
    client_preface_seen: bool,
    client_preface_valid: bool,
    goaways: Vec<GoawaySummary>,
    frames: Vec<FrameRecord>,
    flow_control: Vec<FlowControlDelta>,
    setting_changes: Vec<SettingChange>,
    violations: Vec<Violation>,
    diagnostics: Vec<Diagnostic>,
    first_frame_seen: [bool; 2],
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            decoder: FrameDecoder::new(),
            connection_windows: [DEFAULT_WINDOW, DEFAULT_WINDOW],
            stream_map: BTreeMap::new(),
            settings: [EndpointSettings::default(); 2],
            last_initiated_stream: [0, 0],
            pending_settings_acks: [0, 0],
            header_blocks: [None, None],
            preface_prefix: Vec::new(),
            preface_decided: false,
            client_preface_seen: false,
            client_preface_valid: false,
            goaways: Vec::new(),
            frames: Vec::new(),
            flow_control: Vec::new(),
            setting_changes: Vec::new(),
            violations: Vec::new(),
            diagnostics: Vec::new(),
            first_frame_seen: [false, false],
        }
    }

    pub fn feed(&mut self, direction: Direction, bytes: &[u8]) -> Result<(), AnalyzerError> {
        if direction == Direction::ClientToServer && !self.preface_decided {
            self.feed_client_preface(bytes);
        } else {
            self.process_frames(direction, bytes);
        }
        Ok(())
    }

    fn feed_client_preface(&mut self, bytes: &[u8]) {
        for (consumed, &byte) in bytes.iter().enumerate() {
            self.preface_prefix.push(byte);
            let index = self.preface_prefix.len() - 1;
            if CLIENT_PREFACE.get(index) != Some(&byte) {
                let tail = &bytes[consumed + 1..];
                let mut replay = std::mem::take(&mut self.preface_prefix);
                replay.extend_from_slice(tail);
                self.preface_decided = true;
                self.client_preface_valid = false;
                self.process_frames(Direction::ClientToServer, &replay);
                self.diagnostic(
                    0,
                    Direction::ClientToServer,
                    None,
                    "missing_client_preface",
                    "client connection preface was not present; input was treated as a frame capture",
                );
                break;
            }
            if self.preface_prefix.len() == CLIENT_PREFACE.len() {
                self.preface_decided = true;
                self.client_preface_seen = true;
                self.client_preface_valid = true;
                self.preface_prefix.clear();
                self.preface_decided = true;
                self.decoder
                    .advance_offset(Direction::ClientToServer, CLIENT_PREFACE.len());
                // Any bytes following the complete preface in this input are
                // normally delivered separately by the decoder below.
                let remaining = &bytes[consumed + 1..];
                if !remaining.is_empty() {
                    self.process_frames(Direction::ClientToServer, remaining);
                }
                return;
            }
        }
    }

    fn process_frames(&mut self, direction: Direction, bytes: &[u8]) {
        for frame in self.decoder.feed(direction, bytes) {
            self.process_frame(frame);
        }
    }

    fn process_frame(&mut self, frame: Frame) {
        let index = dir_index(frame.direction);
        let frame_type = frame_type_name(&frame.frame_type);
        self.frames.push(FrameRecord {
            offset: frame.offset,
            direction: frame.direction,
            frame_type: frame_type.clone(),
            flags: frame.flags,
            stream_id: frame.stream_id,
            length: frame.payload.len(),
        });

        if !self.first_frame_seen[index] {
            self.first_frame_seen[index] = true;
            if frame.frame_type != FrameType::Settings {
                self.violation(
                    &frame,
                    "first_frame_not_settings",
                    "the first frame sent by each endpoint must be a non-ACK SETTINGS frame".into(),
                );
            } else if frame.flags & FLAG_ACK != 0 {
                self.violation(
                    &frame,
                    "first_frame_settings_ack",
                    "the first frame sent by each endpoint cannot be a SETTINGS acknowledgement"
                        .into(),
                );
            }
        }
        if frame.reserved_stream_id_bit {
            self.diagnostic(
                frame.offset,
                frame.direction,
                (frame.stream_id != 0).then_some(frame.stream_id),
                "reserved_stream_id_bit",
                "reserved stream-ID bit was set; the bit is ignored as required by HTTP/2",
            );
        }

        if frame.payload.len() > self.settings[dir_index(frame.direction.opposite())].max_frame_size
        {
            self.violation(
                &frame,
                "frame_size_exceeded",
                format!(
                    "{} byte frame exceeds peer-advertised maximum of {} bytes",
                    frame.payload.len(),
                    self.settings[dir_index(frame.direction.opposite())].max_frame_size
                ),
            );
        }

        if let Some(block) = self.header_blocks[index] {
            if frame.frame_type != FrameType::Continuation || frame.stream_id != block.stream_id {
                self.violation(
                    &frame,
                    "continuation_interleaved",
                    format!(
                        "{} on stream {} interrupted the required CONTINUATION sequence for stream {}",
                        frame_type, frame.stream_id, block.stream_id
                    ),
                );
            }
        } else if frame.frame_type == FrameType::Continuation {
            self.violation(
                &frame,
                "unexpected_continuation",
                "CONTINUATION arrived without an open header block".into(),
            );
        }

        match frame.frame_type {
            FrameType::Data => self.process_data(&frame),
            FrameType::Headers => self.process_headers(&frame),
            FrameType::Continuation => self.process_continuation(&frame),
            FrameType::Settings => self.process_settings(&frame),
            FrameType::WindowUpdate => self.process_window_update(&frame),
            FrameType::RstStream => self.process_rst_stream(&frame),
            FrameType::Goaway => self.process_goaway(&frame),
            FrameType::Ping => self.process_ping(&frame),
            FrameType::Priority => self.process_priority(&frame),
            FrameType::PushPromise => self.process_push_promise(&frame),
            FrameType::Unknown(code) => self.diagnostic(
                frame.offset,
                frame.direction,
                Some(frame.stream_id),
                "unknown_frame_type",
                format!("unknown extension frame type 0x{code:02x} was ignored"),
            ),
        }
    }

    fn process_data(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "data_on_stream_zero",
                "DATA requires a nonzero stream ID".into(),
            );
            return;
        }
        let Some((data_start, data_end)) = self.payload_data_range(frame, true) else {
            return;
        };
        let dir = dir_index(frame.direction);
        let flow_len = frame.payload.len() as i64;
        let old_conn = self.connection_windows[dir];
        self.connection_windows[dir] -= flow_len;
        if !self.stream_map.contains_key(&frame.stream_id) {
            self.violation(
                frame,
                "data_on_idle_stream",
                "DATA arrived on an idle stream".into(),
            );
            self.record_flow(
                frame,
                Some(frame.stream_id),
                WindowSnapshot {
                    connection_before: old_conn,
                    connection_after: self.connection_windows[dir],
                    stream_before: None,
                    stream_after: None,
                },
                "DATA",
            );
            return;
        }
        let (closed, reserved_remote, old_stream, new_stream) = {
            let stream = self.stream_map.get_mut(&frame.stream_id).unwrap();
            let closed = stream.closed[dir] || stream.reset_error_code.is_some();
            let reserved_remote = stream.pushed && !stream.push_headers_received;
            let old_stream = stream.send_windows[dir];
            stream.send_windows[dir] -= flow_len;
            stream.data_bytes[dir] += (data_end - data_start) as u64;
            stream.data_flow_bytes[dir] += flow_len as u64;
            (
                closed,
                reserved_remote,
                old_stream,
                stream.send_windows[dir],
            )
        };
        if reserved_remote {
            self.violation(
                frame,
                "data_on_reserved_stream",
                "DATA arrived on a pushed stream before its response HEADERS".into(),
            );
        }
        if closed {
            self.violation(
                frame,
                "data_on_closed_stream",
                "DATA arrived after this endpoint closed or reset the stream".into(),
            );
        }
        if self.connection_windows[dir] < 0 {
            self.violation(
                frame,
                "connection_flow_control_exceeded",
                "DATA reduced the connection send window below zero".into(),
            );
        }
        if new_stream < 0 {
            self.violation(
                frame,
                "stream_flow_control_exceeded",
                "DATA reduced the stream send window below zero".into(),
            );
        }
        self.record_flow(
            frame,
            Some(frame.stream_id),
            WindowSnapshot {
                connection_before: old_conn,
                connection_after: self.connection_windows[dir],
                stream_before: Some(old_stream),
                stream_after: Some(new_stream),
            },
            "DATA",
        );
        if frame.flags & FLAG_END_STREAM != 0 {
            self.close_direction(frame.stream_id, frame.direction, frame);
        }
    }

    fn process_headers(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "headers_on_stream_zero",
                "HEADERS requires a nonzero stream ID".into(),
            );
            return;
        }
        let Some((fragment_start, fragment_end)) = self.headers_fragment_range(frame) else {
            return;
        };
        let newly_opened = self.open_stream(frame, false);
        if !newly_opened {
            let closed_from_sender = if let Some(stream) = self.stream_map.get_mut(&frame.stream_id)
            {
                if stream.pushed && frame.direction == Direction::ServerToClient {
                    stream.push_headers_received = true;
                }
                stream.closed[dir_index(frame.direction)]
            } else {
                false
            };
            if closed_from_sender {
                self.violation(
                    frame,
                    "headers_on_closed_stream",
                    "HEADERS arrived after this endpoint closed the stream".into(),
                );
            }
        }
        self.account_header_fragment(frame, frame.stream_id, fragment_end - fragment_start);
        if frame.flags & FLAG_END_HEADERS == 0 {
            self.header_blocks[dir_index(frame.direction)] = Some(HeaderBlock {
                stream_id: frame.stream_id,
                stats_stream_id: frame.stream_id,
                total_bytes: fragment_end - fragment_start,
                truncated: false,
            });
        } else {
            self.finish_header_block(frame, frame.stream_id, fragment_end - fragment_start);
        }
        if frame.flags & FLAG_END_STREAM != 0 {
            self.close_direction(frame.stream_id, frame.direction, frame);
        }
    }

    fn process_continuation(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "continuation_on_stream_zero",
                "CONTINUATION requires a nonzero stream ID".into(),
            );
            return;
        }
        let index = dir_index(frame.direction);
        let Some(mut block) = self.header_blocks[index] else {
            return;
        };
        if block.stream_id != frame.stream_id {
            return;
        }
        block.total_bytes = block.total_bytes.saturating_add(frame.payload.len());
        if block.total_bytes > MAX_HEADER_BLOCK && !block.truncated {
            block.truncated = true;
            self.diagnostic(
                frame.offset,
                frame.direction,
                Some(frame.stream_id),
                "header_block_limit",
                format!("header block exceeded the {} byte accounting limit; HPACK bytes are counted without buffering payload", MAX_HEADER_BLOCK),
            );
        }
        self.header_blocks[index] = Some(block);
        self.account_header_fragment(frame, block.stats_stream_id, frame.payload.len());
        if frame.flags & FLAG_END_HEADERS != 0 {
            self.header_blocks[index] = None;
            self.finish_header_block(frame, block.stats_stream_id, block.total_bytes);
        }
    }

    fn process_settings(&mut self, frame: &Frame) {
        if frame.stream_id != 0 {
            self.violation(
                frame,
                "settings_on_stream",
                "SETTINGS must use stream 0".into(),
            );
            return;
        }
        let ack = frame.flags & FLAG_ACK != 0;
        if ack {
            if !frame.payload.is_empty() {
                self.violation(
                    frame,
                    "settings_ack_payload",
                    "SETTINGS with ACK must have an empty payload".into(),
                );
            }
            let peer = dir_index(frame.direction.opposite());
            if self.pending_settings_acks[peer] == 0 {
                self.violation(
                    frame,
                    "unexpected_settings_ack",
                    "SETTINGS ACK has no preceding SETTINGS from the peer".into(),
                );
            } else {
                self.pending_settings_acks[peer] -= 1;
            }
            return;
        }
        let (settings, trailing) = frame.payload.as_chunks::<6>();
        if !trailing.is_empty() {
            self.violation(
                frame,
                "invalid_settings_length",
                "SETTINGS payload length must be a multiple of six".into(),
            );
            return;
        }
        self.pending_settings_acks[dir_index(frame.direction)] += 1;
        for setting in settings {
            let id = u16::from_be_bytes([setting[0], setting[1]]);
            let value = u32::from_be_bytes([setting[2], setting[3], setting[4], setting[5]]);
            let name = setting_name(id).to_owned();
            self.setting_changes.push(SettingChange {
                offset: frame.offset,
                direction: frame.direction,
                setting_id: id,
                name: name.clone(),
                value,
            });
            let endpoint = dir_index(frame.direction);
            match id {
                0x1 => self.settings[endpoint].header_table_size = Some(value),
                0x2 => {
                    if frame.direction == Direction::ServerToClient {
                        self.violation(
                            frame,
                            "server_enable_push",
                            "a server must not send SETTINGS_ENABLE_PUSH".into(),
                        );
                    }
                    if value > 1 {
                        self.violation(
                            frame,
                            "invalid_enable_push",
                            "SETTINGS_ENABLE_PUSH must be 0 or 1".into(),
                        );
                    } else {
                        self.settings[endpoint].enable_push = Some(value == 1);
                    }
                }
                0x3 => self.settings[endpoint].max_concurrent_streams = Some(value),
                0x4 => {
                    if value as i64 > MAX_WINDOW {
                        self.violation(
                            frame,
                            "invalid_initial_window_size",
                            "SETTINGS_INITIAL_WINDOW_SIZE exceeds 2^31-1".into(),
                        );
                    } else {
                        let previous = self.settings[endpoint].initial_window_size;
                        let next = value as i64;
                        self.settings[endpoint].initial_window_size = next;
                        let sender = dir_index(frame.direction.opposite());
                        let mut overflowed_streams = Vec::new();
                        for (stream_id, stream) in self.stream_map.iter_mut() {
                            let before = stream.send_windows[sender];
                            let after = before + (next - previous);
                            stream.send_windows[sender] = after;
                            if after > MAX_WINDOW {
                                overflowed_streams.push(*stream_id);
                            }
                            self.flow_control.push(FlowControlDelta {
                                offset: frame.offset,
                                direction: frame.direction.opposite(),
                                stream_id: Some(*stream_id),
                                connection_before: self.connection_windows[sender],
                                connection_after: self.connection_windows[sender],
                                stream_before: Some(before),
                                stream_after: Some(after),
                                cause: "SETTINGS_INITIAL_WINDOW_SIZE".into(),
                            });
                        }
                        for stream_id in overflowed_streams {
                            self.violation(
                                frame,
                                "stream_window_overflow",
                                format!("initial window change overflowed stream {stream_id}"),
                            );
                        }
                    }
                }
                0x5 => {
                    if !(16_384..=16_777_215).contains(&value) {
                        self.violation(
                            frame,
                            "invalid_max_frame_size",
                            "SETTINGS_MAX_FRAME_SIZE must be between 16384 and 16777215".into(),
                        );
                    } else {
                        // This setting constrains frames sent by the peer.
                        self.settings[endpoint].max_frame_size = value as usize;
                    }
                }
                0x6 => self.settings[endpoint].max_header_list_size = Some(value),
                0x8 => {
                    if value > 1 {
                        self.violation(
                            frame,
                            "invalid_enable_connect_protocol",
                            "SETTINGS_ENABLE_CONNECT_PROTOCOL must be 0 or 1".into(),
                        );
                    } else {
                        self.settings[endpoint].enable_connect_protocol = Some(value == 1);
                    }
                }
                _ => self.diagnostic(
                    frame.offset,
                    frame.direction,
                    None,
                    "unknown_setting",
                    format!("unknown SETTINGS identifier {id} was ignored"),
                ),
            }
        }
    }

    fn process_window_update(&mut self, frame: &Frame) {
        if frame.payload.len() != 4 {
            self.violation(
                frame,
                "invalid_window_update_length",
                "WINDOW_UPDATE payload must be exactly four bytes".into(),
            );
            return;
        }
        let increment = u32::from_be_bytes(frame.payload[..4].try_into().unwrap()) & 0x7fff_ffff;
        if increment == 0 {
            self.violation(
                frame,
                "zero_window_update",
                "WINDOW_UPDATE increment must not be zero".into(),
            );
            return;
        }
        let sender = dir_index(frame.direction.opposite());
        let old_conn = self.connection_windows[sender];
        let mut old_stream = None;
        let mut new_stream = None;
        if frame.stream_id == 0 {
            let next = old_conn + increment as i64;
            if next > MAX_WINDOW {
                self.violation(
                    frame,
                    "connection_window_overflow",
                    "WINDOW_UPDATE would raise connection window above 2^31-1".into(),
                );
            } else {
                self.connection_windows[sender] = next;
            }
        } else if self.stream_map.contains_key(&frame.stream_id) {
            let (before, after, overflow) = {
                let stream = self.stream_map.get_mut(&frame.stream_id).unwrap();
                let before = stream.send_windows[sender];
                let next = before + increment as i64;
                let overflow = next > MAX_WINDOW;
                if !overflow {
                    stream.send_windows[sender] = next;
                }
                (before, stream.send_windows[sender], overflow)
            };
            if overflow {
                self.violation(
                    frame,
                    "stream_window_overflow",
                    "WINDOW_UPDATE would raise stream window above 2^31-1".into(),
                );
            }
            old_stream = Some(before);
            new_stream = Some(after);
        } else {
            self.violation(
                frame,
                "window_update_on_idle_stream",
                "stream WINDOW_UPDATE arrived on an idle stream".into(),
            );
        }
        self.record_flow(
            frame,
            (frame.stream_id != 0).then_some(frame.stream_id),
            WindowSnapshot {
                connection_before: old_conn,
                connection_after: self.connection_windows[sender],
                stream_before: old_stream,
                stream_after: new_stream,
            },
            "WINDOW_UPDATE",
        );
    }

    fn process_rst_stream(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "rst_stream_on_zero",
                "RST_STREAM requires a nonzero stream ID".into(),
            );
            return;
        }
        if frame.payload.len() != 4 {
            self.violation(
                frame,
                "invalid_rst_stream_length",
                "RST_STREAM payload must be exactly four bytes".into(),
            );
            return;
        }
        let error = u32::from_be_bytes(frame.payload[..4].try_into().unwrap());
        if !self.stream_map.contains_key(&frame.stream_id) {
            self.violation(
                frame,
                "rst_stream_on_idle_stream",
                "RST_STREAM arrived on an idle stream".into(),
            );
            return;
        }
        let already_closed = {
            let stream = self.stream_map.get_mut(&frame.stream_id).unwrap();
            let was_closed = stream.closed == [true, true] || stream.reset_error_code.is_some();
            stream.reset_error_code = Some(error);
            stream.closed = [true, true];
            was_closed
        };
        if already_closed {
            self.violation(
                frame,
                "rst_stream_on_closed_stream",
                "RST_STREAM arrived on an already closed stream".into(),
            );
        }
    }

    fn process_goaway(&mut self, frame: &Frame) {
        if frame.stream_id != 0 {
            self.violation(frame, "goaway_on_stream", "GOAWAY must use stream 0".into());
            return;
        }
        if frame.payload.len() < 8 {
            self.violation(
                frame,
                "invalid_goaway_length",
                "GOAWAY payload must contain at least eight bytes".into(),
            );
            return;
        }
        let last_stream_id =
            u32::from_be_bytes(frame.payload[0..4].try_into().unwrap()) & 0x7fff_ffff;
        if let Some(previous) = self
            .goaways
            .iter()
            .rev()
            .find(|goaway| goaway.direction == frame.direction)
        {
            if last_stream_id > previous.last_stream_id {
                self.violation(
                    frame,
                    "goaway_last_stream_increased",
                    format!(
                        "GOAWAY last-stream-id increased from {} to {last_stream_id}",
                        previous.last_stream_id
                    ),
                );
            }
        }
        let error_code = u32::from_be_bytes(frame.payload[4..8].try_into().unwrap());
        self.goaways.push(GoawaySummary {
            offset: frame.offset,
            direction: frame.direction,
            last_stream_id,
            error_code,
            debug_data_length: frame.payload.len() - 8,
        });
        let excluded_streams: Vec<u32> = self
            .stream_map
            .iter()
            .filter_map(|(stream_id, stream)| {
                (stream.initiated_by == frame.direction.opposite() && *stream_id > last_stream_id)
                    .then_some(*stream_id)
            })
            .collect();
        for stream_id in excluded_streams {
            self.diagnostic(
                frame.offset,
                frame.direction,
                Some(stream_id),
                "goaway_unprocessed_stream",
                format!("peer GOAWAY last-stream-id {last_stream_id} excludes this stream"),
            );
        }
    }

    fn process_ping(&mut self, frame: &Frame) {
        if frame.stream_id != 0 {
            self.violation(frame, "ping_on_stream", "PING must use stream 0".into());
        }
        if frame.payload.len() != 8 {
            self.violation(
                frame,
                "invalid_ping_length",
                "PING payload must be exactly eight bytes".into(),
            );
        }
    }

    fn process_priority(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "priority_on_stream_zero",
                "PRIORITY requires a nonzero stream ID".into(),
            );
        }
        if frame.payload.len() != 5 {
            self.violation(
                frame,
                "invalid_priority_length",
                "PRIORITY payload must be exactly five bytes".into(),
            );
            return;
        }
        let dependency = u32::from_be_bytes(frame.payload[..4].try_into().unwrap()) & 0x7fff_ffff;
        if dependency == frame.stream_id {
            self.violation(
                frame,
                "priority_self_dependency",
                "stream cannot depend on itself".into(),
            );
        }
    }

    fn process_push_promise(&mut self, frame: &Frame) {
        if frame.stream_id == 0 {
            self.violation(
                frame,
                "push_promise_on_zero",
                "PUSH_PROMISE requires a nonzero parent stream".into(),
            );
            return;
        }
        if frame.direction == Direction::ClientToServer {
            self.violation(
                frame,
                "client_push_promise",
                "a client must not send PUSH_PROMISE".into(),
            );
        }
        if self.settings[dir_index(Direction::ClientToServer)].enable_push == Some(false) {
            self.violation(
                frame,
                "push_disabled",
                "server sent PUSH_PROMISE after the client disabled push".into(),
            );
        }
        let Some((start, end)) = self.push_promise_fragment_range(frame) else {
            return;
        };
        if let Some(parent) = self.stream_map.get(&frame.stream_id) {
            if parent.closed[dir_index(frame.direction)] {
                self.violation(
                    frame,
                    "push_on_closed_stream",
                    "PUSH_PROMISE parent stream is closed from the sender's side".into(),
                );
            }
        } else {
            self.violation(
                frame,
                "push_on_idle_stream",
                "PUSH_PROMISE parent stream is idle".into(),
            );
        }
        let promised_id =
            u32::from_be_bytes(frame.payload[start - 4..start].try_into().unwrap()) & 0x7fff_ffff;
        if promised_id == 0 || promised_id & 1 != 0 {
            self.violation(
                frame,
                "invalid_promised_stream_id",
                "server-pushed stream IDs must be nonzero even numbers".into(),
            );
        } else if promised_id <= self.last_initiated_stream[dir_index(Direction::ServerToClient)] {
            self.violation(
                frame,
                "non_monotonic_stream_id",
                "promised stream ID is not greater than the server's previous stream ID".into(),
            );
        } else if self.stream_map.contains_key(&promised_id) {
            self.violation(
                frame,
                "reused_stream_id",
                "PUSH_PROMISE reused an existing stream ID".into(),
            );
        } else {
            if !self.goaways.is_empty() {
                self.violation(
                    frame,
                    "stream_after_goaway",
                    "PUSH_PROMISE opened a stream after GOAWAY was observed".into(),
                );
            }
            let active = self
                .stream_map
                .values()
                .filter(|stream| {
                    stream.initiated_by == Direction::ServerToClient
                        && stream.state() != StreamState::Closed
                })
                .count();
            if let Some(limit) =
                self.settings[dir_index(Direction::ClientToServer)].max_concurrent_streams
            {
                if active >= limit as usize {
                    self.violation(
                        frame,
                        "max_concurrent_streams_exceeded",
                        format!("server push exceeds peer limit of {limit}"),
                    );
                }
            }
            self.last_initiated_stream[dir_index(Direction::ServerToClient)] =
                self.last_initiated_stream[dir_index(Direction::ServerToClient)].max(promised_id);
            self.stream_map.insert(
                promised_id,
                Stream::new(frame.direction, &self.settings, true),
            );
        }
        self.account_header_fragment(frame, promised_id, end - start);
        if frame.flags & FLAG_END_HEADERS == 0 {
            self.header_blocks[dir_index(frame.direction)] = Some(HeaderBlock {
                stream_id: frame.stream_id,
                stats_stream_id: promised_id,
                total_bytes: end - start,
                truncated: false,
            });
        } else {
            self.finish_header_block(frame, promised_id, end - start);
        }
    }

    fn open_stream(&mut self, frame: &Frame, pushed: bool) -> bool {
        if let Some(stream) = self.stream_map.get(&frame.stream_id) {
            if stream.reset_error_code.is_some() || stream.closed == [true, true] {
                self.violation(
                    frame,
                    "reused_stream_id",
                    "HEADERS attempted to reopen a closed stream".into(),
                );
            }
            return false;
        }
        if !self.goaways.is_empty() {
            self.violation(
                frame,
                "stream_after_goaway",
                "new stream opened after GOAWAY was observed".into(),
            );
        }
        let direction = dir_index(frame.direction);
        let odd = frame.stream_id & 1 == 1;
        let expected_odd = frame.direction == Direction::ClientToServer;
        if frame.direction == Direction::ServerToClient && !pushed {
            self.violation(
                frame,
                "server_stream_without_push",
                "server cannot initiate a stream with HEADERS; use PUSH_PROMISE".into(),
            );
        }
        if odd != expected_odd && !pushed {
            self.violation(
                frame,
                "invalid_stream_id_parity",
                "new stream ID parity does not match its initiating endpoint".into(),
            );
        }
        if !pushed && frame.stream_id <= self.last_initiated_stream[direction] {
            self.violation(
                frame,
                "non_monotonic_stream_id",
                "new stream ID is not greater than the endpoint's previous stream ID".into(),
            );
        }
        self.last_initiated_stream[direction] =
            self.last_initiated_stream[direction].max(frame.stream_id);
        let active = self
            .stream_map
            .values()
            .filter(|stream| {
                stream.initiated_by == frame.direction && stream.state() != StreamState::Closed
            })
            .count();
        if let Some(limit) =
            self.settings[dir_index(frame.direction.opposite())].max_concurrent_streams
        {
            if active >= limit as usize {
                self.violation(
                    frame,
                    "max_concurrent_streams_exceeded",
                    format!("new stream exceeds peer limit of {limit}"),
                );
            }
        }
        self.stream_map.insert(
            frame.stream_id,
            Stream::new(frame.direction, &self.settings, pushed),
        );
        true
    }

    fn payload_data_range(&mut self, frame: &Frame, padded: bool) -> Option<(usize, usize)> {
        if frame.flags & FLAG_PADDED == 0 || !padded {
            return Some((0, frame.payload.len()));
        }
        let Some(&pad_len) = frame.payload.first() else {
            self.violation(
                frame,
                "missing_padding_length",
                "PADDED frame has no Pad Length field".into(),
            );
            return None;
        };
        let pad_len = pad_len as usize;
        if pad_len > frame.payload.len() - 1 {
            self.violation(
                frame,
                "invalid_padding_length",
                "Pad Length exceeds the bytes remaining in the frame".into(),
            );
            return None;
        }
        Some((1, frame.payload.len() - pad_len))
    }

    fn headers_fragment_range(&mut self, frame: &Frame) -> Option<(usize, usize)> {
        let mut start = 0;
        let mut end = frame.payload.len();
        if frame.flags & FLAG_PADDED != 0 {
            let Some(&pad_len) = frame.payload.first() else {
                self.violation(
                    frame,
                    "missing_padding_length",
                    "padded HEADERS has no Pad Length field".into(),
                );
                return None;
            };
            start = 1;
            if pad_len as usize > end.saturating_sub(start) {
                self.violation(
                    frame,
                    "invalid_padding_length",
                    "HEADERS Pad Length exceeds the remaining payload".into(),
                );
                return None;
            }
            end -= pad_len as usize;
        }
        if frame.flags & FLAG_PRIORITY != 0 {
            if end.saturating_sub(start) < 5 {
                self.violation(
                    frame,
                    "short_headers_priority",
                    "HEADERS priority section requires five bytes".into(),
                );
                return None;
            }
            let dependency =
                u32::from_be_bytes(frame.payload[start..start + 4].try_into().unwrap())
                    & 0x7fff_ffff;
            if dependency == frame.stream_id {
                self.violation(
                    frame,
                    "priority_self_dependency",
                    "stream cannot depend on itself".into(),
                );
            }
            start += 5;
        }
        Some((start, end))
    }

    fn push_promise_fragment_range(&mut self, frame: &Frame) -> Option<(usize, usize)> {
        let mut start = 0;
        let mut end = frame.payload.len();
        if frame.flags & FLAG_PADDED != 0 {
            let Some(&pad_len) = frame.payload.first() else {
                self.violation(
                    frame,
                    "missing_padding_length",
                    "padded PUSH_PROMISE has no Pad Length field".into(),
                );
                return None;
            };
            start = 1;
            if pad_len as usize > end.saturating_sub(start) {
                self.violation(
                    frame,
                    "invalid_padding_length",
                    "PUSH_PROMISE Pad Length exceeds the remaining payload".into(),
                );
                return None;
            }
            end -= pad_len as usize;
        }
        if end.saturating_sub(start) < 4 {
            self.violation(
                frame,
                "short_push_promise",
                "PUSH_PROMISE requires a four-byte promised stream ID".into(),
            );
            return None;
        }
        start += 4;
        Some((start, end))
    }

    fn account_header_fragment(&mut self, frame: &Frame, stats_stream_id: u32, bytes: usize) {
        if let Some(stream) = self.stream_map.get_mut(&stats_stream_id) {
            let direction = dir_index(frame.direction);
            stream.header_block_bytes[direction] += bytes as u64;
            stream.hpack_bytes[direction] += bytes as u64;
        }
    }

    fn finish_header_block(&mut self, frame: &Frame, stats_stream_id: u32, total_bytes: usize) {
        self.diagnostic(
            frame.offset,
            frame.direction,
            Some(stats_stream_id),
            "hpack_not_decoded",
            format!("accounted for {total_bytes} HPACK bytes; header decompression is unsupported"),
        );
        if total_bytes > MAX_HEADER_BLOCK {
            self.diagnostic(
                frame.offset,
                frame.direction,
                Some(stats_stream_id),
                "header_block_limit",
                format!(
                    "header block length {total_bytes} exceeds the {} byte tracking limit",
                    MAX_HEADER_BLOCK
                ),
            );
        }
    }

    fn close_direction(&mut self, stream_id: u32, direction: Direction, frame: &Frame) {
        if let Some(stream) = self.stream_map.get_mut(&stream_id) {
            stream.closed[dir_index(direction)] = true;
        } else {
            self.violation(
                frame,
                "close_idle_stream",
                "END_STREAM occurred on an idle stream".into(),
            );
        }
    }

    fn record_flow(
        &mut self,
        frame: &Frame,
        stream_id: Option<u32>,
        snapshot: WindowSnapshot,
        cause: &str,
    ) {
        self.flow_control.push(FlowControlDelta {
            offset: frame.offset,
            direction: if cause == "DATA" {
                frame.direction
            } else {
                frame.direction.opposite()
            },
            stream_id,
            connection_before: snapshot.connection_before,
            connection_after: snapshot.connection_after,
            stream_before: snapshot.stream_before,
            stream_after: snapshot.stream_after,
            cause: cause.into(),
        });
    }

    fn violation(&mut self, frame: &Frame, code: &str, message: String) {
        self.violations.push(Violation {
            offset: frame.offset,
            direction: frame.direction,
            stream_id: (frame.stream_id != 0).then_some(frame.stream_id),
            code: code.into(),
            message,
        });
    }

    fn diagnostic(
        &mut self,
        offset: u64,
        direction: Direction,
        stream_id: Option<u32>,
        code: &str,
        message: impl Into<String>,
    ) {
        self.diagnostics.push(Diagnostic {
            offset,
            direction,
            stream_id,
            code: code.into(),
            message: message.into(),
        });
    }

    pub fn report(&self) -> AnalysisReport {
        let streams = self
            .stream_map
            .iter()
            .map(|(stream_id, stream)| StreamSummary {
                stream_id: *stream_id,
                initiated_by: stream.initiated_by,
                state: stream.state(),
                data_bytes: stream.data_bytes,
                data_flow_bytes: stream.data_flow_bytes,
                header_block_bytes: stream.header_block_bytes,
                hpack_bytes: stream.hpack_bytes,
                send_windows: stream.send_windows,
                reset_error_code: stream.reset_error_code,
                pushed: stream.pushed,
            })
            .collect();
        AnalysisReport {
            connection: ConnectionSummary {
                client_preface_seen: self.client_preface_seen,
                client_preface_valid: self.client_preface_valid,
                connection_windows: self.connection_windows,
                goaway: self.goaways.clone(),
                pending_settings_acks: self.pending_settings_acks,
                effective_settings: [
                    EndpointSettingsSummary::from(Direction::ClientToServer, self.settings[0]),
                    EndpointSettingsSummary::from(Direction::ServerToClient, self.settings[1]),
                ],
                pending_frame_bytes: [
                    self.decoder.pending_len(Direction::ClientToServer),
                    self.decoder.pending_len(Direction::ServerToClient),
                ],
                pending_client_preface_bytes: self.preface_prefix.len(),
            },
            frames: self.frames.clone(),
            streams,
            flow_control: self.flow_control.clone(),
            settings: self.setting_changes.clone(),
            violations: self.violations.clone(),
            diagnostics: self.diagnostics.clone(),
        }
    }

    /// Returns a final report and diagnoses bytes left in a partial preface or frame.
    pub fn finish(&self) -> AnalysisReport {
        let mut report = self.report();
        if !self.preface_prefix.is_empty() {
            report.diagnostics.push(Diagnostic {
                offset: 0,
                direction: Direction::ClientToServer,
                stream_id: None,
                code: "truncated_client_preface".into(),
                message: format!(
                    "capture ended with {} bytes of an incomplete client connection preface",
                    self.preface_prefix.len()
                ),
            });
        }
        for direction in [Direction::ClientToServer, Direction::ServerToClient] {
            let pending = self.decoder.pending_len(direction);
            if pending != 0 {
                report.diagnostics.push(Diagnostic {
                    offset: self.decoder.pending_offset(direction),
                    direction,
                    stream_id: None,
                    code: "truncated_frame".into(),
                    message: format!("capture ended with {pending} bytes of an incomplete frame"),
                });
            }
        }
        report
    }
}

impl EndpointSettingsSummary {
    fn from(endpoint: Direction, settings: EndpointSettings) -> Self {
        Self {
            endpoint,
            initial_window_size: settings.initial_window_size,
            max_frame_size: settings.max_frame_size,
            max_concurrent_streams: settings.max_concurrent_streams,
            header_table_size: settings.header_table_size,
            max_header_list_size: settings.max_header_list_size,
            enable_push: settings.enable_push,
            enable_connect_protocol: settings.enable_connect_protocol,
        }
    }
}

fn dir_index(direction: Direction) -> usize {
    match direction {
        Direction::ClientToServer => 0,
        Direction::ServerToClient => 1,
    }
}

fn frame_type_name(frame_type: &FrameType) -> String {
    match frame_type {
        FrameType::Data => "DATA".into(),
        FrameType::Headers => "HEADERS".into(),
        FrameType::Priority => "PRIORITY".into(),
        FrameType::RstStream => "RST_STREAM".into(),
        FrameType::Settings => "SETTINGS".into(),
        FrameType::PushPromise => "PUSH_PROMISE".into(),
        FrameType::Ping => "PING".into(),
        FrameType::Goaway => "GOAWAY".into(),
        FrameType::WindowUpdate => "WINDOW_UPDATE".into(),
        FrameType::Continuation => "CONTINUATION".into(),
        FrameType::Unknown(code) => format!("UNKNOWN_0x{code:02x}"),
    }
}

fn setting_name(id: u16) -> &'static str {
    match id {
        0x1 => "HEADER_TABLE_SIZE",
        0x2 => "ENABLE_PUSH",
        0x3 => "MAX_CONCURRENT_STREAMS",
        0x4 => "INITIAL_WINDOW_SIZE",
        0x5 => "MAX_FRAME_SIZE",
        0x6 => "MAX_HEADER_LIST_SIZE",
        0x8 => "ENABLE_CONNECT_PROTOCOL",
        _ => "UNKNOWN",
    }
}
