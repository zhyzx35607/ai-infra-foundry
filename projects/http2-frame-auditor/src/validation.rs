use crate::decoder::Frame;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub offset: u64,
    pub code: &'static str,
    pub message: String,
}

/// Tracks connection-level frame sequencing and validates selected RFC 9113 rules.
#[derive(Debug, Default)]
pub struct Validator {
    first_frame: bool,
    continuation_stream: Option<u32>,
    goaway_seen: bool,
}

impl Validator {
    pub fn validate(&mut self, frame: &Frame) -> Vec<Finding> {
        let mut out = Vec::new();
        let err = |code, message: String| Finding {
            offset: frame.offset,
            code,
            message,
        };
        if !self.first_frame {
            self.first_frame = true;
            if frame.frame_type != 4 || frame.stream_id != 0 || frame.flags & 1 != 0 {
                out.push(err(
                    "SETTINGS_REQUIRED",
                    "first frame must be a non-ACK SETTINGS on stream 0".into(),
                ));
            }
        }
        if let Some(stream) = self.continuation_stream {
            if frame.frame_type != 9 || frame.stream_id != stream {
                out.push(err(
                    "CONTINUATION_SEQUENCE",
                    format!("expected CONTINUATION on stream {stream}"),
                ));
                self.continuation_stream = None;
            }
        }
        let stream_zero = matches!(frame.frame_type, 4 | 6 | 7 | 8);
        if stream_zero && frame.stream_id != 0 {
            out.push(err(
                "STREAM_ID",
                "connection-level frame requires stream 0".into(),
            ));
        }
        if matches!(frame.frame_type, 0 | 1 | 2 | 3 | 5 | 9) && frame.stream_id == 0 {
            out.push(err(
                "STREAM_ID",
                "frame requires a non-zero stream ID".into(),
            ));
        }
        let len = frame.length as usize;
        match frame.frame_type {
            2 if len != 5 => out.push(err(
                "PRIORITY_LENGTH",
                "PRIORITY payload length must be 5".into(),
            )),
            3 if len != 4 => out.push(err(
                "RST_STREAM_LENGTH",
                "RST_STREAM payload length must be 4".into(),
            )),
            4 if frame.flags & 1 != 0 && len != 0 => out.push(err(
                "SETTINGS_ACK_LENGTH",
                "SETTINGS ACK payload must be empty".into(),
            )),
            4 if frame.flags & 1 == 0 && !len.is_multiple_of(6) => out.push(err(
                "SETTINGS_LENGTH",
                "SETTINGS payload length must be divisible by 6".into(),
            )),
            6 if len != 8 => out.push(err("PING_LENGTH", "PING payload length must be 8".into())),
            7 if len < 8 => out.push(err(
                "GOAWAY_LENGTH",
                "GOAWAY payload must be at least 8 bytes".into(),
            )),
            8 if len != 4 => out.push(err(
                "WINDOW_UPDATE_LENGTH",
                "WINDOW_UPDATE payload length must be 4".into(),
            )),
            _ => {}
        }
        if frame.frame_type == 5 && frame.flags & 0x4 != 0 {
            out.push(err(
                "PUSH_PROMISE_END_HEADERS",
                "PUSH_PROMISE cannot set END_STREAM".into(),
            ));
        }
        if frame.frame_type == 9 && frame.flags & 0x4 != 0 {
            self.continuation_stream = None;
        } else if matches!(frame.frame_type, 1 | 5) && frame.flags & 0x4 == 0 {
            self.continuation_stream = Some(frame.stream_id);
        }
        if self.goaway_seen && frame.frame_type != 7 {
            out.push(err("AFTER_GOAWAY", "frame follows GOAWAY".into()));
        }
        if frame.frame_type == 7 {
            self.goaway_seen = true;
        }
        out
    }
}

pub fn reserved_stream_bit(frame: &Frame) -> bool {
    frame.stream_id & 0x8000_0000 != 0
}
