//! Small deterministic HTTP/2 frame-stream fixtures for the CLI and tests.
//!
//! The generator deliberately emits wire bytes only; it does not depend on the
//! decoder and can therefore also be used to exercise it from integration
//! tests or shell scripts.

/// Built-in capture shapes supported by [`generate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scenario {
    /// SETTINGS, SETTINGS acknowledgement, HEADERS, then DATA on stream 1.
    Valid,
    /// A frame header promises five payload bytes, but only two are present.
    Truncated,
    /// A complete frame whose payload exceeds the default 16,384-byte limit.
    Oversized,
    /// A PING frame illegally uses stream 1 instead of stream 0.
    StreamId,
    /// A PING frame has a seven-byte payload instead of eight.
    ControlLength,
    /// A HEADERS block requiring CONTINUATION is interrupted by a PING.
    Sequence,
    /// The reserved high bit in the 31-bit stream identifier is set.
    ReservedBit,
}

impl Scenario {
    /// Parse a stable scenario name accepted by the command line interface.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "valid" => Some(Self::Valid),
            "truncated" => Some(Self::Truncated),
            "oversized" => Some(Self::Oversized),
            "stream-id" => Some(Self::StreamId),
            "control-length" => Some(Self::ControlLength),
            "sequence" => Some(Self::Sequence),
            "reserved-bit" => Some(Self::ReservedBit),
            _ => None,
        }
    }

    /// Return the canonical command-line name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Truncated => "truncated",
            Self::Oversized => "oversized",
            Self::StreamId => "stream-id",
            Self::ControlLength => "control-length",
            Self::Sequence => "sequence",
            Self::ReservedBit => "reserved-bit",
        }
    }
}

/// Produce deterministic binary bytes for a built-in capture scenario.
pub fn generate(scenario: Scenario) -> Vec<u8> {
    let mut bytes = Vec::new();
    match scenario {
        Scenario::Valid => {
            frame(&mut bytes, 4, 0, 0, &[]); // SETTINGS
            frame(&mut bytes, 4, 1, 0, &[]); // SETTINGS ACK
            frame(&mut bytes, 1, 4, 1, &[0x82]); // HEADERS, END_HEADERS
            frame(&mut bytes, 0, 1, 1, b"hello"); // DATA, END_STREAM
        }
        Scenario::Truncated => {
            bytes.extend_from_slice(&[0, 0, 5, 0, 0, 0, 0, 0, 1]);
            bytes.extend_from_slice(&[0xaa, 0xbb]);
        }
        Scenario::Oversized => {
            let payload = vec![0; 16_385];
            frame(&mut bytes, 0, 0, 1, &payload);
        }
        Scenario::StreamId => frame(&mut bytes, 6, 0, 1, b"12345678"),
        Scenario::ControlLength => frame(&mut bytes, 6, 0, 0, b"1234567"),
        Scenario::Sequence => {
            frame(&mut bytes, 1, 0, 1, &[0x82]); // HEADERS without END_HEADERS
            frame(&mut bytes, 6, 0, 0, b"12345678"); // illegal interleaving
            frame(&mut bytes, 9, 4, 1, &[0x01]); // late CONTINUATION
        }
        Scenario::ReservedBit => {
            bytes.extend_from_slice(&[0, 0, 8, 6, 0, 0x80, 0, 0, 0]);
            bytes.extend_from_slice(b"12345678");
        }
    }
    bytes
}

fn frame(out: &mut Vec<u8>, kind: u8, flags: u8, stream_id: u32, payload: &[u8]) {
    let len = payload.len();
    out.push(((len >> 16) & 0xff) as u8);
    out.push(((len >> 8) & 0xff) as u8);
    out.push((len & 0xff) as u8);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&(stream_id & 0x7fff_ffff).to_be_bytes());
    out.extend_from_slice(payload);
}

#[cfg(test)]
mod tests {
    use super::{generate, Scenario};

    #[test]
    fn scenarios_are_named_and_repeatable() {
        for scenario in [
            Scenario::Valid,
            Scenario::Truncated,
            Scenario::Oversized,
            Scenario::StreamId,
            Scenario::ControlLength,
            Scenario::Sequence,
            Scenario::ReservedBit,
        ] {
            assert_eq!(Scenario::parse(scenario.name()), Some(scenario));
            assert_eq!(generate(scenario), generate(scenario));
        }
    }

    #[test]
    fn oversized_fixture_has_full_payload_and_truncation_is_short() {
        assert_eq!(generate(Scenario::Oversized).len(), 9 + 16_385);
        assert_eq!(generate(Scenario::Truncated).len(), 11);
    }
}
