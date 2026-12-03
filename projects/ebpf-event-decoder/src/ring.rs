use crate::model::{
    parse_event_payload, DecodeBatch, DecodeConfig, DecodeDiagnostic, DiagnosticKind, Endianness,
    RecordSource, SequenceTracker,
};

const HEADER_SIZE: usize = 8;
const BUSY_BIT: u32 = 1 << 31;
const DISCARD_BIT: u32 = 1 << 30;
const LENGTH_MASK: u32 = !(BUSY_BIT | DISCARD_BIT);

/// Incrementally decodes BPF ring-buffer records.
///
/// Offsets are logical byte offsets in the order supplied to `feed`. For a
/// circular snapshot, `feed_circular` presents the selected window in logical
/// order, so offsets continue monotonically across the physical wrap point.
pub struct RingDecoder {
    config: DecodeConfig,
    buffer: Vec<u8>,
    head: usize,
    buffer_offset: u64,
    input_offset: u64,
    skip_remaining: usize,
    sequences: SequenceTracker,
    busy_offset: Option<u64>,
    has_input: bool,
    circular_capacity: Option<usize>,
}

impl RingDecoder {
    pub fn new(config: DecodeConfig) -> Self {
        Self {
            config,
            buffer: Vec::new(),
            head: 0,
            buffer_offset: 0,
            input_offset: 0,
            skip_remaining: 0,
            sequences: SequenceTracker::default(),
            busy_offset: None,
            has_input: false,
            circular_capacity: None,
        }
    }

    /// Supplies another portion of a logical ring stream.
    pub fn feed(&mut self, input: &[u8]) -> DecodeBatch {
        let mut batch = DecodeBatch::new();
        let buffer_limit = self.config.max_buffer_size.max(HEADER_SIZE);
        let mut remaining = input;

        loop {
            self.parse_available(&mut batch, buffer_limit);

            if remaining.is_empty() {
                break;
            }

            if self.skip_remaining > 0 {
                let skipped = remaining.len().min(self.skip_remaining);
                self.buffer_offset = self.buffer_offset.saturating_add(skipped as u64);
                self.input_offset = self.input_offset.saturating_add(skipped as u64);
                self.has_input |= skipped > 0;
                self.skip_remaining -= skipped;
                remaining = &remaining[skipped..];
                continue;
            }

            self.compact_buffer();
            let available = buffer_limit.saturating_sub(self.buffer.len());
            if available == 0 {
                if self.busy_offset.is_some() {
                    // Records behind a busy reservation are not yet visible
                    // to a ring consumer. Keep the reservation intact and
                    // account for input which cannot be retained within the
                    // configured bound.
                    batch.diagnostics.push(DecodeDiagnostic {
                        offset: self.input_offset,
                        kind: DiagnosticKind::BusyPending,
                        count: 1,
                        bytes: remaining.len() as u64,
                        message: "input bytes were dropped because a busy ring record filled the bounded buffer".into(),
                    });
                    self.input_offset = self.input_offset.saturating_add(remaining.len() as u64);
                    self.has_input = true;
                    break;
                }
                // `parse_available` normally consumes or rejects a full
                // buffer. This fallback bounds memory if a malformed or busy
                // record prevents progress.
                let skip = self.buffer.len().min(self.alignment());
                if skip == 0 {
                    break;
                }
                batch.diagnostics.push(DecodeDiagnostic {
                    offset: self.buffer_offset,
                    kind: DiagnosticKind::Oversized,
                    count: 1,
                    bytes: skip as u64,
                    message: "ring record could not fit within the configured buffer limit".into(),
                });
                self.consume(skip);
                continue;
            }

            let copied = available.min(remaining.len());
            self.buffer.extend_from_slice(&remaining[..copied]);
            self.input_offset = self.input_offset.saturating_add(copied as u64);
            self.has_input |= copied > 0;
            remaining = &remaining[copied..];
        }

        self.parse_available(&mut batch, buffer_limit);
        batch
    }

    /// Feeds a window from a physical ring allocation, splitting at wraparound.
    /// `length` must not exceed the supplied ring allocation's capacity.
    pub fn feed_circular(&mut self, storage: &[u8], start: usize, length: usize) -> DecodeBatch {
        if storage.is_empty() {
            if length == 0 {
                return DecodeBatch::new();
            }
            return self.invalid_circular_window(length);
        }
        if length > storage.len() {
            return self.invalid_circular_window(length);
        }

        let start = start % storage.len();
        if let Some(capacity) = self.circular_capacity {
            if capacity != storage.len() {
                return self.invalid_circular_window(length);
            }
        } else {
            self.circular_capacity = Some(storage.len());
            if !self.has_input && self.buffer.is_empty() {
                self.buffer_offset = start as u64;
                self.input_offset = start as u64;
            }
        }

        if let Some(busy_offset) = self.busy_offset {
            if (busy_offset % storage.len() as u64) as usize == start {
                // A fresh physical snapshot can contain the producer's
                // updated header and payload for the same reservation.
                self.buffer.clear();
                self.head = 0;
                self.buffer_offset = busy_offset;
                self.input_offset = busy_offset;
                self.busy_offset = None;
            }
        }

        let expected_start = (self.input_offset % storage.len() as u64) as usize;
        if expected_start != start {
            let gap = (start + storage.len() - expected_start) % storage.len();
            let buffered = self.buffer.len().saturating_sub(self.head);
            let mut batch = DecodeBatch::new();
            if buffered > 0 {
                batch.diagnostics.push(DecodeDiagnostic {
                    offset: self.buffer_offset,
                    kind: DiagnosticKind::Truncated,
                    count: 1,
                    bytes: buffered as u64,
                    message: "partial ring record was abandoned when the circular input window skipped bytes".into(),
                });
                self.buffer.clear();
                self.head = 0;
                self.buffer_offset = self.input_offset;
            }
            batch.diagnostics.push(DecodeDiagnostic {
                offset: self.input_offset,
                kind: DiagnosticKind::Corrupt,
                count: 1,
                bytes: gap as u64,
                message: "circular input window skipped physical ring bytes".into(),
            });
            self.input_offset = self.input_offset.saturating_add(gap as u64);
            self.buffer_offset = self.input_offset;
            let first_length = length.min(storage.len() - start);
            batch.append(self.feed(&storage[start..start + first_length]));
            if first_length < length {
                batch.append(self.feed(&storage[..length - first_length]));
            }
            return batch;
        }

        let first_length = length.min(storage.len() - start);
        let mut batch = self.feed(&storage[start..start + first_length]);
        if first_length < length {
            let wrapped = self.feed(&storage[..length - first_length]);
            batch.events.extend(wrapped.events);
            batch.diagnostics.extend(wrapped.diagnostics);
        }
        batch
    }

    /// Marks the end of input and reports any incomplete or producer-owned record.
    pub fn finish(&mut self) -> DecodeBatch {
        let mut batch = DecodeBatch::new();
        self.parse_available(&mut batch, self.config.max_buffer_size.max(HEADER_SIZE));

        let buffered = self.buffer.len().saturating_sub(self.head);
        if buffered > 0 || self.skip_remaining > 0 {
            let offset = self.busy_offset.unwrap_or(self.buffer_offset);
            if self.busy_offset.is_some() {
                batch.diagnostics.push(DecodeDiagnostic {
                    offset,
                    kind: DiagnosticKind::BusyPending,
                    count: 1,
                    bytes: buffered.saturating_add(self.skip_remaining) as u64,
                    message: "ring record still has the BPF busy flag set at end of input".into(),
                });
            } else {
                batch.diagnostics.push(DecodeDiagnostic {
                    offset,
                    kind: DiagnosticKind::Truncated,
                    count: 1,
                    bytes: buffered.saturating_add(self.skip_remaining) as u64,
                    message:
                        "input ended before the ring record and its alignment padding were complete"
                            .into(),
                });
            }
        }

        self.buffer.clear();
        self.head = 0;
        self.skip_remaining = 0;
        self.busy_offset = None;
        batch
    }

    fn parse_available(&mut self, batch: &mut DecodeBatch, buffer_limit: usize) {
        loop {
            let buffered = self.buffer.len().saturating_sub(self.head);
            if buffered < HEADER_SIZE {
                return;
            }

            let header = &self.buffer[self.head..self.head + 4];
            let word = read_u32(header, self.config.endianness);
            let payload_len = (word & LENGTH_MASK) as usize;
            let is_busy = word & BUSY_BIT != 0;
            let is_discarded = word & DISCARD_BIT != 0;
            if is_busy {
                self.busy_offset = Some(self.buffer_offset);
                return;
            }
            self.busy_offset = None;

            let Some(unpadded_len) = HEADER_SIZE.checked_add(payload_len) else {
                self.report_oversized(batch, payload_len, buffer_limit);
                continue;
            };
            let Some(record_len) = align_up(unpadded_len, self.alignment()) else {
                self.report_oversized(batch, payload_len, buffer_limit);
                continue;
            };

            if payload_len > self.config.max_record_size || record_len > buffer_limit {
                self.report_oversized(batch, payload_len, buffer_limit);
                continue;
            }
            if buffered < record_len {
                return;
            }

            let offset = self.buffer_offset;
            if is_discarded {
                batch.diagnostics.push(DecodeDiagnostic {
                    offset,
                    kind: DiagnosticKind::Discarded,
                    count: 1,
                    bytes: payload_len as u64,
                    message: format!("BPF ring record was discarded by its producer ({payload_len} payload bytes)"),
                });
                self.consume(record_len);
                continue;
            }

            let payload_start = self.head + HEADER_SIZE;
            let payload_end = payload_start + payload_len;
            match parse_event_payload(
                &self.buffer[payload_start..payload_end],
                offset,
                RecordSource::Ring,
                self.config.endianness,
            ) {
                Ok(event) => {
                    if let Some(gap) = self.sequences.observe(event.sequence, offset) {
                        batch.diagnostics.push(gap);
                    }
                    batch.events.push(event);
                }
                Err(message) => batch.diagnostics.push(DecodeDiagnostic {
                    offset,
                    kind: DiagnosticKind::InvalidEvent,
                    count: 1,
                    bytes: payload_len as u64,
                    message,
                }),
            }

            self.consume(record_len);
        }
    }

    fn report_oversized(
        &mut self,
        batch: &mut DecodeBatch,
        payload_len: usize,
        buffer_limit: usize,
    ) {
        let offset = self.buffer_offset;
        let alignment = self.alignment();
        let buffered = self.buffer.len().saturating_sub(self.head);
        let unpadded_len = HEADER_SIZE.checked_add(payload_len);
        let record_len = unpadded_len.and_then(|len| align_up(len, alignment));

        batch.diagnostics.push(DecodeDiagnostic {
            offset,
            kind: DiagnosticKind::Oversized,
            count: 1,
            bytes: payload_len as u64,
            message: if payload_len > self.config.max_record_size {
                format!(
                    "ring payload length {payload_len} exceeds configured maximum {}",
                    self.config.max_record_size
                )
            } else {
                format!("ring record requires more than the configured {buffer_limit}-byte buffer")
            },
        });

        // If the claimed record fits inside the configured buffer, skip its
        // complete aligned extent. Otherwise drop one aligned record header
        // unit and continue scanning from the next possible boundary.
        let skip_total = record_len
            .filter(|length| *length <= buffer_limit)
            .unwrap_or_else(|| alignment.max(HEADER_SIZE));
        let skip_now = buffered.min(skip_total);
        self.consume(skip_now);
        self.skip_remaining = skip_total.saturating_sub(skip_now);
    }

    fn invalid_circular_window(&self, length: usize) -> DecodeBatch {
        let mut batch = DecodeBatch::new();
        batch.diagnostics.push(DecodeDiagnostic {
            offset: self.buffer_offset,
            kind: DiagnosticKind::Corrupt,
            count: 1,
            bytes: length as u64,
            message: "circular ring window exceeds the physical ring capacity".into(),
        });
        batch
    }

    fn alignment(&self) -> usize {
        self.config.alignment.max(1)
    }

    fn consume(&mut self, bytes: usize) {
        let available = self.buffer.len().saturating_sub(self.head);
        let consumed = bytes.min(available);
        self.head += consumed;
        self.buffer_offset = self.buffer_offset.saturating_add(consumed as u64);
        if self.head == self.buffer.len() {
            self.buffer.clear();
            self.head = 0;
        }
    }

    fn compact_buffer(&mut self) {
        if self.head > 0 {
            self.buffer.drain(..self.head);
            self.head = 0;
        }
    }
}

fn read_u32(bytes: &[u8], endianness: Endianness) -> u32 {
    let raw = [bytes[0], bytes[1], bytes[2], bytes[3]];
    match endianness {
        Endianness::Little => u32::from_le_bytes(raw),
        Endianness::Big => u32::from_be_bytes(raw),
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

#[cfg(test)]
mod tests {
    use super::{align_up, RingDecoder, BUSY_BIT, DISCARD_BIT};
    use crate::model::{DecodeConfig, DiagnosticKind, Event};

    #[test]
    fn incrementally_decodes_records_and_circular_wrap_with_loss_diagnostics() {
        let record = ring_record(b"plain", 0);
        let mut decoder = RingDecoder::new(DecodeConfig::default());
        let split = 5;
        let first = decoder.feed(&record[..split]);
        assert!(first.events.is_empty());
        let mut batch = decoder.feed(&record[split..]);
        batch.append(decoder.finish());
        assert_eq!(batch.events.len(), 1);

        let mut stream = event_record(11);
        stream.extend_from_slice(&event_record(14));
        stream.extend_from_slice(&ring_record(b"gone", DISCARD_BIT));
        let mut decoder = RingDecoder::new(DecodeConfig::default());
        let mut batch = decoder.feed(&stream);
        batch.append(decoder.finish());
        assert_eq!(batch.events.len(), 2);
        assert!(batch.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::SequenceGap && diagnostic.count == 2
        }));
        assert!(batch.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::Discarded && diagnostic.bytes == 4
        }));

        let wrapped = ring_record(b"x", 0);
        let mut storage = vec![0; 32];
        let start = 28;
        let capacity = storage.len();
        for (index, byte) in wrapped.iter().enumerate() {
            storage[(start + index) % capacity] = *byte;
        }
        let mut decoder = RingDecoder::new(DecodeConfig::default());
        let batch = decoder.feed_circular(&storage, start, wrapped.len());
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0].offset, start as u64);
        assert!(matches!(batch.events[0].event, Event::Unknown(_)));
    }

    #[test]
    fn busy_records_stay_pending_and_bounded_input_loss_is_reported() {
        let config = DecodeConfig {
            max_record_size: 8,
            max_buffer_size: 16,
            ..DecodeConfig::default()
        };
        let mut decoder = RingDecoder::new(config);
        let mut busy = Vec::new();
        busy.extend_from_slice(&(BUSY_BIT | 8).to_le_bytes());
        busy.extend_from_slice(&[0; 12]);
        let batch = decoder.feed(&busy);
        assert!(batch.events.is_empty());

        let overflow = decoder.feed(b"more!");
        assert!(overflow.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::BusyPending && diagnostic.bytes == 5
        }));
        let final_batch = decoder.finish();
        assert!(final_batch.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::BusyPending && diagnostic.bytes == 16
        }));

        let mut storage = vec![0; 32];
        let start = 8;
        let busy_word = (BUSY_BIT | 1).to_le_bytes();
        storage[start..start + 4].copy_from_slice(&busy_word);
        storage[start + 4..start + 8].fill(0);
        storage[start + 8] = b'z';
        let mut decoder = RingDecoder::new(DecodeConfig::default());
        let pending = decoder.feed_circular(&storage, start, 16);
        assert!(pending.events.is_empty());

        storage[start..start + 4].copy_from_slice(&1_u32.to_le_bytes());
        let published = decoder.feed_circular(&storage, start, 16);
        assert_eq!(published.events.len(), 1);
        assert_eq!(published.events[0].offset, start as u64);
    }

    fn ring_record(payload: &[u8], flags: u32) -> Vec<u8> {
        let word = (payload.len() as u32) | flags;
        let mut record = Vec::new();
        record.extend_from_slice(&word.to_le_bytes());
        record.extend_from_slice(&[0; 4]);
        record.extend_from_slice(payload);
        let padded = align_up(record.len(), 8).expect("alignment does not overflow");
        record.resize(padded, 0);
        record
    }

    fn event_record(sequence: u64) -> Vec<u8> {
        let mut payload = b"EBPF".to_vec();
        payload.extend_from_slice(&[1, 99, 0, 0]);
        payload.extend_from_slice(&sequence.to_le_bytes());
        payload.push(b'v');
        ring_record(&payload, 0)
    }
}
