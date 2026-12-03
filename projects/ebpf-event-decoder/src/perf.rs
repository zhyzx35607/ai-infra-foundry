use crate::model::{
    parse_event_payload, DecodeBatch, DecodeConfig, DecodeDiagnostic, DiagnosticKind, Endianness,
    Event, RecordSource, SequenceTracker,
};

const PERF_HEADER_SIZE: usize = 8;
const PERF_RECORD_LOST: u32 = 2;

/// Incremental decoder for the eight-byte Linux `perf_event_header` format.
///
/// Input offsets are logical offsets from the first byte supplied to this decoder. A
/// record is emitted only when its complete aligned span is available. The buffer is
/// capped by `DecodeConfig::max_buffer_size` and malformed headers trigger a bounded
/// scan for the next plausible header.
pub struct PerfDecoder {
    config: DecodeConfig,
    buffer: Vec<u8>,
    buffer_offset: u64,
    total_input: u64,
    sequence_tracker: SequenceTracker,
    finished: bool,
}

impl PerfDecoder {
    pub fn new(config: DecodeConfig) -> Self {
        let max_buffer_size = config.max_buffer_size.max(PERF_HEADER_SIZE);
        Self {
            config: DecodeConfig {
                alignment: config.alignment.max(1),
                max_record_size: config.max_record_size.max(PERF_HEADER_SIZE),
                max_buffer_size,
                ..config
            },
            buffer: Vec::new(),
            buffer_offset: 0,
            total_input: 0,
            sequence_tracker: SequenceTracker::default(),
            finished: false,
        }
    }

    /// Feed another chunk and return every event or diagnostic that became decidable.
    pub fn feed(&mut self, bytes: &[u8]) -> DecodeBatch {
        let mut batch = DecodeBatch::new();
        if self.finished {
            if !bytes.is_empty() {
                batch.diagnostics.push(DecodeDiagnostic {
                    offset: self.total_input,
                    kind: DiagnosticKind::Corrupt,
                    count: 0,
                    bytes: bytes.len() as u64,
                    message: "bytes supplied after perf decoder was finished".to_owned(),
                });
            }
            return batch;
        }

        let mut consumed = 0;
        while consumed < bytes.len() {
            self.parse_available(&mut batch);

            let available = self
                .config
                .max_buffer_size
                .saturating_sub(self.buffer.len());
            if available == 0 {
                // A well-formed but oversized declared record is normally handled by
                // parse_available. This fallback guarantees progress for inconsistent
                // limits and never permits the pending buffer to grow beyond its cap.
                self.resynchronize(
                    &mut batch,
                    DiagnosticKind::Oversized,
                    "pending perf record cannot fit in the configured buffer limit",
                );
                continue;
            }

            let take = available.min(bytes.len() - consumed);
            self.buffer
                .extend_from_slice(&bytes[consumed..consumed + take]);
            self.total_input = self.total_input.saturating_add(take as u64);
            consumed += take;
            self.parse_available(&mut batch);
        }

        batch
    }

    /// Finish the stream, reporting any incomplete trailing record exactly once.
    pub fn finish(&mut self) -> DecodeBatch {
        let mut batch = DecodeBatch::new();
        if self.finished {
            return batch;
        }
        self.parse_available(&mut batch);
        if !self.buffer.is_empty() {
            batch.diagnostics.push(DecodeDiagnostic {
                offset: self.buffer_offset,
                kind: DiagnosticKind::Truncated,
                count: 0,
                bytes: self.buffer.len() as u64,
                message: "input ended inside a perf record or its alignment padding".to_owned(),
            });
            self.advance(self.buffer.len());
        }
        self.finished = true;
        batch
    }

    fn parse_available(&mut self, batch: &mut DecodeBatch) {
        loop {
            if self.buffer.len() < PERF_HEADER_SIZE {
                return;
            }

            let record_type = read_u32(&self.buffer[0..4], self.config.endianness);
            let record_size = read_u16(&self.buffer[6..8], self.config.endianness) as usize;
            if record_size < PERF_HEADER_SIZE {
                self.resynchronize(
                    batch,
                    DiagnosticKind::Corrupt,
                    &format!("perf record size {record_size} is smaller than its header"),
                );
                continue;
            }
            if record_size > self.config.max_record_size
                || record_size > self.config.max_buffer_size
            {
                self.resynchronize(
                    batch,
                    DiagnosticKind::Oversized,
                    &format!(
                        "perf record size {record_size} exceeds configured record or buffer limit"
                    ),
                );
                continue;
            }

            let Some(record_span) = align_up(record_size, self.config.alignment) else {
                self.resynchronize(
                    batch,
                    DiagnosticKind::Oversized,
                    "aligned perf record size overflowed",
                );
                continue;
            };
            if record_span > self.config.max_buffer_size {
                self.resynchronize(
                    batch,
                    DiagnosticKind::Oversized,
                    &format!(
                        "aligned perf record span {record_span} exceeds configured buffer limit"
                    ),
                );
                continue;
            }
            if self.buffer.len() < record_span {
                return;
            }

            let offset = self.buffer_offset;
            let payload = self.buffer[PERF_HEADER_SIZE..record_size].to_vec();
            if record_type == PERF_RECORD_LOST {
                self.decode_lost(&payload, offset, record_size, batch);
            } else {
                self.decode_event(record_type, &payload, offset, batch);
            }
            self.advance(record_span);
        }
    }

    fn decode_lost(
        &mut self,
        payload: &[u8],
        offset: u64,
        record_size: usize,
        batch: &mut DecodeBatch,
    ) {
        if payload.len() < 16 {
            batch.diagnostics.push(DecodeDiagnostic {
                offset,
                kind: DiagnosticKind::Corrupt,
                count: 0,
                bytes: record_size as u64,
                message: format!(
                    "PERF_RECORD_LOST payload has {} bytes, expected at least 16",
                    payload.len()
                ),
            });
            return;
        }

        let lost = read_u64(&payload[8..16], self.config.endianness);
        batch.diagnostics.push(DecodeDiagnostic {
            offset,
            kind: DiagnosticKind::LostSamples,
            count: lost,
            bytes: record_size as u64,
            message: format!("perf reported {lost} lost sample(s)"),
        });
    }

    fn decode_event(
        &mut self,
        record_type: u32,
        payload: &[u8],
        offset: u64,
        batch: &mut DecodeBatch,
    ) {
        match parse_event_payload(payload, offset, RecordSource::Perf, self.config.endianness) {
            Ok(mut envelope) => {
                if let Event::Unknown(unknown) = &mut envelope.event {
                    if unknown.kind.is_none() && record_type <= u8::MAX as u32 {
                        unknown.kind = Some(record_type as u8);
                    }
                }
                if let Some(diagnostic) = self.sequence_tracker.observe(envelope.sequence, offset) {
                    batch.diagnostics.push(diagnostic);
                }
                batch.events.push(envelope);
            }
            Err(message) => batch.diagnostics.push(DecodeDiagnostic {
                offset,
                kind: DiagnosticKind::InvalidEvent,
                count: 0,
                bytes: payload.len() as u64,
                message: format!("invalid event payload in perf record: {message}"),
            }),
        }
    }

    fn resynchronize(&mut self, batch: &mut DecodeBatch, kind: DiagnosticKind, message: &str) {
        let start_offset = self.buffer_offset;
        let next = self.find_next_header();
        let skipped = match next {
            Some(position) => position,
            None => self.buffer.len().saturating_sub(PERF_HEADER_SIZE - 1),
        };
        let skipped = skipped.max(1).min(self.buffer.len());
        batch.diagnostics.push(DecodeDiagnostic {
            offset: start_offset,
            kind,
            count: 0,
            bytes: skipped as u64,
            message: format!("{message}; skipped {skipped} byte(s) while resynchronizing"),
        });
        self.advance(skipped);
    }

    fn find_next_header(&self) -> Option<usize> {
        if self.buffer.len() < PERF_HEADER_SIZE + 1 {
            return None;
        }
        for position in 1..=self.buffer.len() - PERF_HEADER_SIZE {
            let record_type =
                read_u32(&self.buffer[position..position + 4], self.config.endianness);
            let size = read_u16(
                &self.buffer[position + 6..position + 8],
                self.config.endianness,
            ) as usize;
            if (1..=u8::MAX as u32).contains(&record_type)
                && size >= PERF_HEADER_SIZE
                && size <= self.config.max_record_size
                && size <= self.config.max_buffer_size
                && align_up(size, self.config.alignment)
                    .is_some_and(|span| span <= self.config.max_buffer_size)
            {
                return Some(position);
            }
        }
        None
    }

    fn advance(&mut self, bytes: usize) {
        self.buffer.drain(..bytes);
        self.buffer_offset = self.buffer_offset.saturating_add(bytes as u64);
    }
}

fn align_up(value: usize, alignment: usize) -> Option<usize> {
    let remainder = value % alignment;
    if remainder == 0 {
        Some(value)
    } else {
        value.checked_add(alignment - remainder)
    }
}

fn read_u16(bytes: &[u8], endian: Endianness) -> u16 {
    let raw = [bytes[0], bytes[1]];
    match endian {
        Endianness::Little => u16::from_le_bytes(raw),
        Endianness::Big => u16::from_be_bytes(raw),
    }
}

fn read_u32(bytes: &[u8], endian: Endianness) -> u32 {
    let raw = [bytes[0], bytes[1], bytes[2], bytes[3]];
    match endian {
        Endianness::Little => u32::from_le_bytes(raw),
        Endianness::Big => u32::from_be_bytes(raw),
    }
}

fn read_u64(bytes: &[u8], endian: Endianness) -> u64 {
    let raw = [
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ];
    match endian {
        Endianness::Little => u64::from_le_bytes(raw),
        Endianness::Big => u64::from_be_bytes(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(alignment: usize) -> DecodeConfig {
        DecodeConfig {
            endianness: Endianness::Little,
            alignment,
            max_record_size: 1024,
            max_buffer_size: 2048,
        }
    }

    fn lost_record(count: u64) -> Vec<u8> {
        let mut record = Vec::new();
        record.extend_from_slice(&PERF_RECORD_LOST.to_le_bytes());
        record.extend_from_slice(&0u16.to_le_bytes());
        record.extend_from_slice(&24u16.to_le_bytes());
        record.extend_from_slice(&7u64.to_le_bytes());
        record.extend_from_slice(&count.to_le_bytes());
        record
    }

    #[test]
    fn parses_lost_record_across_chunks_and_alignment() {
        let bytes = lost_record(9);
        let mut decoder = PerfDecoder::new(config(8));
        let mut batch = decoder.feed(&bytes[..5]);
        assert!(batch.diagnostics.is_empty());
        let next = decoder.feed(&bytes[5..]);
        batch.diagnostics.extend(next.diagnostics);
        assert_eq!(batch.diagnostics.len(), 1);
        assert_eq!(batch.diagnostics[0].kind, DiagnosticKind::LostSamples);
        assert_eq!(batch.diagnostics[0].count, 9);
        assert!(decoder.finish().diagnostics.is_empty());
    }

    #[test]
    fn finish_reports_incomplete_record_at_its_start_offset() {
        let bytes = lost_record(4);
        let mut decoder = PerfDecoder::new(config(8));
        decoder.feed(&bytes[..10]);
        let batch = decoder.finish();
        assert_eq!(batch.diagnostics.len(), 1);
        assert_eq!(batch.diagnostics[0].kind, DiagnosticKind::Truncated);
        assert_eq!(batch.diagnostics[0].offset, 0);
    }
}
