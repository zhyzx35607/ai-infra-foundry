use serde::{Deserialize, Serialize};

/// Byte order used by the perf and event payload headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Endianness {
    #[default]
    Little,
    Big,
}

/// Bounds and wire-format settings shared by the streaming decoders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeConfig {
    pub endianness: Endianness,
    pub alignment: usize,
    pub max_record_size: usize,
    pub max_buffer_size: usize,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        Self {
            endianness: Endianness::Little,
            alignment: 8,
            max_record_size: 1024 * 1024,
            max_buffer_size: 2 * 1024 * 1024,
        }
    }
}

impl DecodeConfig {
    /// Check bounds that would otherwise make a streaming parser unable to
    /// make progress or keep its pending storage bounded.
    pub fn validate(&self) -> Result<(), String> {
        if self.alignment == 0 {
            return Err("alignment must be greater than zero".to_owned());
        }
        if self.max_record_size == 0 {
            return Err("maximum record size must be greater than zero".to_owned());
        }
        if self.max_buffer_size == 0 {
            return Err("maximum buffer size must be greater than zero".to_owned());
        }
        if self.max_record_size > self.max_buffer_size {
            return Err("maximum buffer size must be at least the maximum record size".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordSource {
    Perf,
    Ring,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub offset: u64,
    pub source: RecordSource,
    pub sequence: Option<u64>,
    pub event: Event,
}

/// Typed events carried by the `EBPF` version-1 payload envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    Process(ProcessEvent),
    Syscall(SyscallEvent),
    Network(NetworkEvent),
    Custom(CustomEvent),
    Unknown(UnknownEvent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessEvent {
    pub pid: u32,
    pub ppid: u32,
    pub executable: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyscallEvent {
    pub pid: u32,
    pub syscall_nr: i32,
    pub result: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkEvent {
    pub pid: u32,
    pub protocol: u8,
    pub direction: u8,
    pub local_port: u16,
    pub remote_port: u16,
    pub local_addr: String,
    pub remote_addr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEvent {
    pub type_id: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownEvent {
    /// Event kind from the envelope, or `None` for an unframed payload.
    pub kind: Option<u8>,
    /// Raw bytes are retained so callers can decode event types added later.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    LostSamples,
    Discarded,
    Corrupt,
    Truncated,
    SequenceGap,
    BusyPending,
    Oversized,
    InvalidEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeDiagnostic {
    pub offset: u64,
    pub kind: DiagnosticKind,
    /// Lost sample count or number of missing sequence values, when known.
    pub count: u64,
    /// Number of bytes implicated by this diagnostic, when known.
    pub bytes: u64,
    pub message: String,
}

impl DecodeDiagnostic {
    pub fn new(offset: u64, kind: DiagnosticKind, message: impl Into<String>) -> Self {
        Self {
            offset,
            kind,
            count: 0,
            bytes: 0,
            message: message.into(),
        }
    }

    pub fn with_count(mut self, count: u64) -> Self {
        self.count = count;
        self
    }

    pub fn with_bytes(mut self, bytes: u64) -> Self {
        self.bytes = bytes;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeBatch {
    pub events: Vec<EventEnvelope>,
    pub diagnostics: Vec<DecodeDiagnostic>,
}

impl DecodeBatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn append(&mut self, mut other: Self) {
        self.events.append(&mut other.events);
        self.diagnostics.append(&mut other.diagnostics);
    }
}

/// Tracks event sequence numbers independently for each input stream.
#[derive(Debug, Clone, Default)]
pub struct SequenceTracker {
    last: Option<u64>,
}

impl SequenceTracker {
    pub fn observe(&mut self, sequence: Option<u64>, offset: u64) -> Option<DecodeDiagnostic> {
        let sequence = sequence?;
        let previous = self.last.replace(sequence);
        let previous = previous?;
        let distance = sequence.wrapping_sub(previous);

        if distance <= 1 || distance > (u64::MAX / 2) {
            return None;
        }

        let missing = distance - 1;
        Some(
            DecodeDiagnostic::new(
                offset,
                DiagnosticKind::SequenceGap,
                format!(
                    "sequence advanced from {previous} to {sequence}, missing {missing} event(s)"
                ),
            )
            .with_count(missing),
        )
    }
}

/// Decode a userspace event payload. Payloads without the `EBPF` envelope are
/// retained verbatim as unknown records for forward compatibility.
///
/// The envelope is 16 bytes: magic (`EBPF`), version (`1`), kind, flags in
/// configured byte order, and a 64-bit sequence number. Integer fields in the
/// kind-specific body use the same byte order. Unknown kinds retain the body.
pub fn parse_event_payload(
    payload: &[u8],
    offset: u64,
    source: RecordSource,
    endianness: Endianness,
) -> Result<EventEnvelope, String> {
    if !payload.starts_with(b"EBPF") {
        return Ok(EventEnvelope {
            offset,
            source,
            sequence: None,
            event: Event::Unknown(UnknownEvent {
                kind: None,
                data: payload.to_vec(),
            }),
        });
    }

    if payload.len() < 16 {
        return Err(format!(
            "event envelope is truncated: expected at least 16 bytes, got {}",
            payload.len()
        ));
    }
    if payload[4] != 1 {
        return Err(format!("unsupported event envelope version {}", payload[4]));
    }

    let kind = payload[5];
    let sequence = read_u64(&payload[8..16], endianness);
    let body = &payload[16..];
    let event = match kind {
        1 => Event::Process(parse_process(body, endianness)?),
        2 => Event::Syscall(parse_syscall(body, endianness)?),
        3 => Event::Network(parse_network(body, endianness)?),
        4 => Event::Custom(parse_custom(body, endianness)?),
        code => Event::Unknown(UnknownEvent {
            kind: Some(code),
            data: body.to_vec(),
        }),
    };

    Ok(EventEnvelope {
        offset,
        source,
        sequence: Some(sequence),
        event,
    })
}

fn parse_process(body: &[u8], endianness: Endianness) -> Result<ProcessEvent, String> {
    require_len(body, 10, "process")?;
    let pid = read_u32(&body[0..4], endianness);
    let ppid = read_u32(&body[4..8], endianness);
    let executable_len = usize::from(read_u16(&body[8..10], endianness));
    let executable_bytes = exact_tail(&body[10..], executable_len, "process executable")?;
    let executable = std::str::from_utf8(executable_bytes)
        .map_err(|error| format!("process executable is not UTF-8: {error}"))?
        .to_owned();
    Ok(ProcessEvent {
        pid,
        ppid,
        executable,
    })
}

fn parse_syscall(body: &[u8], endianness: Endianness) -> Result<SyscallEvent, String> {
    require_len(body, 16, "syscall")?;
    if body.len() != 16 {
        return Err(format!(
            "syscall body has trailing bytes: expected 16, got {}",
            body.len()
        ));
    }
    Ok(SyscallEvent {
        pid: read_u32(&body[0..4], endianness),
        syscall_nr: read_i32(&body[4..8], endianness),
        result: read_i64(&body[8..16], endianness),
    })
}

fn parse_network(body: &[u8], endianness: Endianness) -> Result<NetworkEvent, String> {
    require_len(body, 12, "network")?;
    let pid = read_u32(&body[0..4], endianness);
    let protocol = body[4];
    let direction = body[5];
    let local_port = read_u16(&body[6..8], endianness);
    let remote_port = read_u16(&body[8..10], endianness);
    let local_len = usize::from(body[10]);
    let local_end = 11usize
        .checked_add(local_len)
        .ok_or_else(|| "network local address length overflows".to_owned())?;
    if body.len() <= local_end {
        return Err("network body is missing the remote address length".to_owned());
    }
    let local_addr = parse_utf8(&body[11..local_end], "network local address")?;
    let remote_len = usize::from(body[local_end]);
    let remote_start = local_end + 1;
    let remote_bytes = exact_tail(&body[remote_start..], remote_len, "network remote address")?;
    let remote_addr = parse_utf8(remote_bytes, "network remote address")?;

    Ok(NetworkEvent {
        pid,
        protocol,
        direction,
        local_port,
        remote_port,
        local_addr,
        remote_addr,
    })
}

fn parse_custom(body: &[u8], endianness: Endianness) -> Result<CustomEvent, String> {
    require_len(body, 4, "custom")?;
    Ok(CustomEvent {
        type_id: read_u32(&body[0..4], endianness),
        data: body[4..].to_vec(),
    })
}

fn parse_utf8(bytes: &[u8], field: &str) -> Result<String, String> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| format!("{field} is not UTF-8: {error}"))
}

fn exact_tail<'a>(bytes: &'a [u8], expected: usize, field: &str) -> Result<&'a [u8], String> {
    if bytes.len() != expected {
        return Err(format!(
            "{field} length does not match envelope: expected {expected} bytes, got {}",
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn require_len(body: &[u8], minimum: usize, event: &str) -> Result<(), String> {
    if body.len() < minimum {
        return Err(format!(
            "{event} body is truncated: expected at least {minimum} bytes, got {}",
            body.len()
        ));
    }
    Ok(())
}

fn read_u16(bytes: &[u8], endianness: Endianness) -> u16 {
    let pair = [bytes[0], bytes[1]];
    match endianness {
        Endianness::Little => u16::from_le_bytes(pair),
        Endianness::Big => u16::from_be_bytes(pair),
    }
}

fn read_u32(bytes: &[u8], endianness: Endianness) -> u32 {
    let word = [bytes[0], bytes[1], bytes[2], bytes[3]];
    match endianness {
        Endianness::Little => u32::from_le_bytes(word),
        Endianness::Big => u32::from_be_bytes(word),
    }
}

fn read_i32(bytes: &[u8], endianness: Endianness) -> i32 {
    let word = [bytes[0], bytes[1], bytes[2], bytes[3]];
    match endianness {
        Endianness::Little => i32::from_le_bytes(word),
        Endianness::Big => i32::from_be_bytes(word),
    }
}

fn read_u64(bytes: &[u8], endianness: Endianness) -> u64 {
    let word = [
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ];
    match endianness {
        Endianness::Little => u64::from_le_bytes(word),
        Endianness::Big => u64::from_be_bytes(word),
    }
}

fn read_i64(bytes: &[u8], endianness: Endianness) -> i64 {
    let word = [
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ];
    match endianness {
        Endianness::Little => i64::from_le_bytes(word),
        Endianness::Big => i64::from_be_bytes(word),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_event_payload, Endianness, Event, ProcessEvent, RecordSource, UnknownEvent};

    #[test]
    fn parses_typed_event_and_preserves_unframed_unknown_payload() {
        let mut payload = b"EBPF".to_vec();
        payload.extend_from_slice(&[1, 1, 0, 0]);
        payload.extend_from_slice(&7u64.to_le_bytes());
        payload.extend_from_slice(&42u32.to_le_bytes());
        payload.extend_from_slice(&9u32.to_le_bytes());
        payload.extend_from_slice(&3u16.to_le_bytes());
        payload.extend_from_slice(b"cmd");

        let event = parse_event_payload(&payload, 16, RecordSource::Ring, Endianness::Little)
            .expect("valid process event");
        assert_eq!(event.sequence, Some(7));
        assert_eq!(
            event.event,
            Event::Process(ProcessEvent {
                pid: 42,
                ppid: 9,
                executable: "cmd".to_owned(),
            })
        );

        let unknown = parse_event_payload(b"future", 32, RecordSource::Perf, Endianness::Little)
            .expect("unframed bytes remain inspectable");
        assert_eq!(
            unknown.event,
            Event::Unknown(UnknownEvent {
                kind: None,
                data: b"future".to_vec(),
            })
        );
    }

    #[test]
    fn rejects_truncated_envelopes_and_detects_sequence_gaps() {
        let error = parse_event_payload(b"EBPF", 0, RecordSource::Ring, Endianness::Little)
            .expect_err("short envelope must be reported");
        assert!(error.contains("truncated"));

        let mut tracker = super::SequenceTracker::default();
        assert!(tracker.observe(Some(10), 0).is_none());
        let diagnostic = tracker.observe(Some(13), 40).expect("gap diagnostic");
        assert_eq!(diagnostic.offset, 40);
        assert_eq!(diagnostic.count, 2);
    }
}
