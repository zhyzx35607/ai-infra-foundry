use serde::Serialize;

/// Direction of bytes on the captured connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

impl Direction {
    pub const fn opposite(self) -> Self {
        match self {
            Self::ClientToServer => Self::ServerToClient,
            Self::ServerToClient => Self::ClientToServer,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientToServer => "client_to_server",
            Self::ServerToClient => "server_to_client",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::ClientToServer => 0,
            Self::ServerToClient => 1,
        }
    }
}

/// The HTTP/2 frame type. Unknown extension types retain their wire code.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "code", rename_all = "snake_case")]
pub enum FrameType {
    Data,
    Headers,
    Priority,
    RstStream,
    Settings,
    PushPromise,
    Ping,
    Goaway,
    WindowUpdate,
    Continuation,
    Unknown(u8),
}

impl FrameType {
    pub const fn from_wire(value: u8) -> Self {
        match value {
            0 => Self::Data,
            1 => Self::Headers,
            2 => Self::Priority,
            3 => Self::RstStream,
            4 => Self::Settings,
            5 => Self::PushPromise,
            6 => Self::Ping,
            7 => Self::Goaway,
            8 => Self::WindowUpdate,
            9 => Self::Continuation,
            other => Self::Unknown(other),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Data => "DATA",
            Self::Headers => "HEADERS",
            Self::Priority => "PRIORITY",
            Self::RstStream => "RST_STREAM",
            Self::Settings => "SETTINGS",
            Self::PushPromise => "PUSH_PROMISE",
            Self::Ping => "PING",
            Self::Goaway => "GOAWAY",
            Self::WindowUpdate => "WINDOW_UPDATE",
            Self::Continuation => "CONTINUATION",
            Self::Unknown(_) => "UNKNOWN",
        }
    }
}

/// A complete frame reconstructed from arbitrarily fragmented input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub offset: u64,
    pub direction: Direction,
    pub frame_type: FrameType,
    pub flags: u8,
    pub stream_id: u32,
    pub reserved_stream_id_bit: bool,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
struct DirectionBuffer {
    bytes: Vec<u8>,
    offset: u64,
}

/// Incremental 9-byte frame-header decoder with independent directional buffers.
#[derive(Clone, Debug, Default)]
pub struct FrameDecoder {
    buffers: [DirectionBuffer; 2],
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a capture fragment and returns all newly completed frames.
    pub fn feed(&mut self, direction: Direction, input: &[u8]) -> Vec<Frame> {
        let buffer = &mut self.buffers[direction.index()];
        buffer.bytes.extend_from_slice(input);
        let mut cursor = 0usize;
        let mut frames = Vec::new();

        while buffer.bytes.len().saturating_sub(cursor) >= 9 {
            let header = &buffer.bytes[cursor..cursor + 9];
            let length = (usize::from(header[0]) << 16)
                | (usize::from(header[1]) << 8)
                | usize::from(header[2]);
            let frame_len = 9 + length;
            if buffer.bytes.len() - cursor < frame_len {
                break;
            }

            let raw_stream_id = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
            let payload_start = cursor + 9;
            let payload_end = payload_start + length;
            frames.push(Frame {
                offset: buffer.offset + cursor as u64,
                direction,
                frame_type: FrameType::from_wire(header[3]),
                flags: header[4],
                stream_id: raw_stream_id & 0x7fff_ffff,
                reserved_stream_id_bit: raw_stream_id & 0x8000_0000 != 0,
                payload: buffer.bytes[payload_start..payload_end].to_vec(),
            });
            cursor += frame_len;
        }

        if cursor != 0 {
            buffer.bytes.drain(..cursor);
            buffer.offset += cursor as u64;
        }
        frames
    }

    /// Number of bytes held for an incomplete frame in a given direction.
    pub fn pending_len(&self, direction: Direction) -> usize {
        self.buffers[direction.index()].bytes.len()
    }

    /// Wire offset at which the pending bytes in a direction begin.
    pub fn pending_offset(&self, direction: Direction) -> u64 {
        self.buffers[direction.index()].offset
    }

    /// Accounts for capture bytes consumed outside the frame decoder, such as the client preface.
    pub fn advance_offset(&mut self, direction: Direction, bytes: usize) {
        let buffer = &mut self.buffers[direction.index()];
        debug_assert!(
            buffer.bytes.is_empty(),
            "cannot advance an offset with pending frame bytes"
        );
        buffer.offset = buffer.offset.saturating_add(bytes as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction, FrameDecoder, FrameType};

    #[test]
    fn reconstructs_fragmented_frames_with_independent_direction_offsets() {
        let mut decoder = FrameDecoder::new();
        let client_data = [0, 0, 3, 0, 1, 0, 0, 0, 1, b'a', b'b', b'c'];
        let server_ping = [0, 0, 8, 6, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];

        assert!(decoder
            .feed(Direction::ClientToServer, &client_data[..7])
            .is_empty());
        assert_eq!(decoder.pending_len(Direction::ClientToServer), 7);

        let server_frames = decoder.feed(Direction::ServerToClient, &server_ping);
        assert_eq!(server_frames.len(), 1);
        assert_eq!(server_frames[0].offset, 0);
        assert_eq!(server_frames[0].frame_type, FrameType::Ping);

        let client_frames = decoder.feed(Direction::ClientToServer, &client_data[7..]);
        assert_eq!(client_frames.len(), 1);
        assert_eq!(client_frames[0].offset, 0);
        assert_eq!(client_frames[0].stream_id, 1);
        assert_eq!(client_frames[0].payload, b"abc");
        assert_eq!(decoder.pending_len(Direction::ClientToServer), 0);
    }
}
