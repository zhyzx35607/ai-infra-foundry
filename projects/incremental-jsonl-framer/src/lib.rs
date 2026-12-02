use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryPolicy {
    /// Discard bytes through the next LF and resume at the following record.
    SkipRecord,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Record {
    pub start_offset: u64,
    /// Offset of the LF delimiter, or the stream end for an unterminated final record.
    pub end_offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FramerError {
    InvalidUtf8 {
        start_offset: u64,
        error_offset: u64,
    },
    RecordTooLarge {
        start_offset: u64,
        limit: usize,
        error_offset: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Record(Record),
    Error(FramerError),
}

/// Incremental LF framer. Memory is bounded by `max_record_bytes` plus the
/// current caller-provided chunk. Feed chunks no larger than the desired read
/// quantum to keep retained memory independent of total stream length.
pub struct JsonlFramer {
    max_record_bytes: usize,
    policy: RecoveryPolicy,
    record: Vec<u8>,
    record_start: u64,
    offset: u64,
    discarding: bool,
    finished: bool,
    peak_retained_bytes: usize,
}

impl JsonlFramer {
    pub fn new(max_record_bytes: usize, policy: RecoveryPolicy) -> Self {
        Self {
            max_record_bytes,
            policy,
            record: Vec::with_capacity(max_record_bytes.min(8192)),
            record_start: 0,
            offset: 0,
            discarding: false,
            finished: false,
            peak_retained_bytes: 0,
        }
    }

    pub fn retained_bytes(&self) -> usize {
        self.record.len()
    }

    pub fn peak_retained_bytes(&self) -> usize {
        self.peak_retained_bytes
    }

    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Event>, &'static str> {
        if self.finished {
            return Err("cannot feed after finish");
        }
        let mut events = Vec::new();
        for &byte in input {
            let at = self.offset;
            self.offset += 1;
            if byte == b'\n' {
                if self.discarding {
                    self.discarding = false;
                    self.record.clear();
                    self.record_start = self.offset;
                    continue;
                }
                self.emit_record(at, &mut events);
                self.record_start = self.offset;
            } else if self.discarding {
                continue;
            } else if self.record.len() == self.max_record_bytes {
                events.push(Event::Error(FramerError::RecordTooLarge {
                    start_offset: self.record_start,
                    limit: self.max_record_bytes,
                    error_offset: at,
                }));
                self.record.clear();
                match self.policy {
                    RecoveryPolicy::SkipRecord => self.discarding = true,
                }
            } else {
                self.record.push(byte);
                self.peak_retained_bytes = self.peak_retained_bytes.max(self.record.len());
            }
        }
        Ok(events)
    }

    pub fn finish(&mut self) -> Result<Vec<Event>, &'static str> {
        if self.finished {
            return Err("finish called more than once");
        }
        self.finished = true;
        let mut events = Vec::new();
        if !self.discarding && !self.record.is_empty() {
            self.emit_record(self.offset, &mut events);
        }
        self.record.clear();
        Ok(events)
    }

    fn emit_record(&mut self, delimiter_offset: u64, events: &mut Vec<Event>) {
        let mut bytes = std::mem::take(&mut self.record);
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        match std::str::from_utf8(&bytes) {
            Ok(_) => events.push(Event::Record(Record {
                start_offset: self.record_start,
                end_offset: delimiter_offset,
                bytes,
            })),
            Err(error) => events.push(Event::Error(FramerError::InvalidUtf8 {
                start_offset: self.record_start,
                error_offset: self.record_start + error.valid_up_to() as u64,
            })),
        }
        self.record = Vec::with_capacity(self.max_record_bytes.min(8192));
    }
}

/// Synchronous reader adapter. Reads a fixed-size chunk and emits events before
/// requesting more input, providing backpressure to the underlying reader.
pub fn read_jsonl<R, F>(
    reader: &mut R,
    chunk_size: usize,
    max_record_bytes: usize,
    policy: RecoveryPolicy,
    mut emit: F,
) -> std::io::Result<()>
where
    R: std::io::Read,
    F: FnMut(Event),
{
    assert!(chunk_size > 0, "chunk_size must be positive");
    let mut framer = JsonlFramer::new(max_record_bytes, policy);
    let mut chunk = vec![0; chunk_size];
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        for event in framer
            .feed(&chunk[..count])
            .expect("reader feeds before finish")
        {
            emit(event);
        }
    }
    for event in framer.finish().expect("reader finishes once") {
        emit(event);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(data: &[u8], chunk: usize) -> Vec<Event> {
        let mut f = JsonlFramer::new(32, RecoveryPolicy::SkipRecord);
        let mut out = Vec::new();
        for part in data.chunks(chunk) {
            out.extend(f.feed(part).unwrap());
        }
        out.extend(f.finish().unwrap());
        out
    }

    #[test]
    fn chunk_boundaries_preserve_events_and_absolute_offsets() {
        let input = b"{\"a\":1}\r\n\xff\n{\"b\":2}";
        let baseline = process(input, input.len());
        for size in 1..=input.len() {
            assert_eq!(process(input, size), baseline);
        }
        assert_eq!(
            baseline,
            vec![
                Event::Record(Record {
                    start_offset: 0,
                    end_offset: 8,
                    bytes: b"{\"a\":1}".to_vec()
                }),
                Event::Error(FramerError::InvalidUtf8 {
                    start_offset: 9,
                    error_offset: 9
                }),
                Event::Record(Record {
                    start_offset: 11,
                    end_offset: 18,
                    bytes: b"{\"b\":2}".to_vec()
                }),
            ]
        );
    }

    #[test]
    fn oversized_record_is_discarded_and_recovery_starts_after_lf() {
        let mut f = JsonlFramer::new(3, RecoveryPolicy::SkipRecord);
        let mut events = f.feed(b"abcd\nxy\n").unwrap();
        events.extend(f.finish().unwrap());
        assert_eq!(
            events,
            vec![
                Event::Error(FramerError::RecordTooLarge {
                    start_offset: 0,
                    limit: 3,
                    error_offset: 3
                }),
                Event::Record(Record {
                    start_offset: 5,
                    end_offset: 7,
                    bytes: b"xy".to_vec()
                }),
            ]
        );
        assert!(f.retained_bytes() <= 3);
    }

    #[test]
    fn reader_adapter_handles_empty_and_unterminated_final_record() {
        let mut input = &b"one\nlast"[..];
        let mut output = Vec::new();
        read_jsonl(&mut input, 2, 8, RecoveryPolicy::SkipRecord, |event| {
            output.push(event)
        })
        .unwrap();
        assert_eq!(output.len(), 2);
    }
}
