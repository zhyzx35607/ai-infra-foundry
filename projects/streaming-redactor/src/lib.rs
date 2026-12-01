use serde::Serialize;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorKind {
    Email,
    Phone,
    SecretToken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Detection {
    pub kind: DetectorKind,
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OffsetSegment {
    pub output_start: u64,
    pub output_end: u64,
    pub input_start: u64,
    pub input_end: u64,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    pub detections: Vec<Detection>,
    pub offsets: Vec<OffsetSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactorError(pub String);

impl fmt::Display for RedactorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RedactorError {}

#[derive(Debug, Clone)]
pub struct Config {
    pub max_lookbehind: usize,
    pub max_output_buffer: usize,
    pub mask: u8,
    pub detect_email: bool,
    pub detect_phone: bool,
    pub detect_secret_token: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_lookbehind: 256,
            max_output_buffer: 64 * 1024,
            mask: b'*',
            detect_email: true,
            detect_phone: true,
            detect_secret_token: true,
        }
    }
}

/// Incremental byte-stream redactor. A feed call returns only output whose rightmost
/// detector boundary can no longer be changed by future bytes.
pub struct Redactor {
    config: Config,
    pending: Vec<u8>,
    input_offset: u64,
    output_offset: u64,
    failed: bool,
}

impl Redactor {
    pub fn new(config: Config) -> Result<Self, RedactorError> {
        if config.max_lookbehind == 0 || config.max_output_buffer == 0 {
            return Err(RedactorError(
                "lookbehind and output buffer limits must be positive".into(),
            ));
        }
        if !config.mask.is_ascii() {
            return Err(RedactorError("mask must be an ASCII byte".into()));
        }
        Ok(Self {
            config,
            pending: Vec::new(),
            input_offset: 0,
            output_offset: 0,
            failed: false,
        })
    }

    pub fn buffered_len(&self) -> usize {
        self.pending.len()
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Result<Redacted, RedactorError> {
        if self.failed {
            return Err(RedactorError("redactor is failed".into()));
        }
        // Process large caller chunks incrementally instead of requiring each feed to
        // fit in one allocation. The retained suffix is bounded by both configured
        // limits, while returned output never exceeds max_output_buffer.
        let capacity = self.config.max_lookbehind + self.config.max_output_buffer;
        if chunk.len() > capacity {
            self.failed = true;
            return Err(RedactorError("input chunk exceeds bounded buffering capacity".into()));
        }
        let next_len = self.pending.len().checked_add(chunk.len())
            .ok_or_else(|| RedactorError("buffer length overflow".into()))?;
        if next_len > capacity {
            self.failed = true;
            return Err(RedactorError("input chunk exceeds bounded buffering capacity".into()));
        }
        self.input_offset = self
            .input_offset
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| RedactorError("input offset overflow".into()))?;
        self.pending.extend_from_slice(chunk);
        let mut safe = self
            .pending
            .len()
            .saturating_sub(self.config.max_lookbehind);
        while safe > 0 && std::str::from_utf8(&self.pending[..safe]).is_err() {
            safe -= 1;
        }
        if safe == 0 {
            return Ok(Redacted {
                text: String::new(),
                detections: Vec::new(),
                offsets: Vec::new(),
            });
        }
        let (out, consumed) = self.process_prefix(safe, false)?;
        self.pending.drain(..consumed);
        Ok(out)
    }

    pub fn finish(&mut self) -> Result<Redacted, RedactorError> {
        if self.failed {
            return Err(RedactorError("redactor is failed".into()));
        }
        if std::str::from_utf8(&self.pending).is_err() {
            self.failed = true;
            return Err(RedactorError("incomplete or invalid UTF-8 sequence".into()));
        }
        let len = self.pending.len();
        let (out, consumed) = self.process_prefix(len, true)?;
        self.pending.drain(..consumed);
        Ok(out)
    }

    fn process_prefix(
        &mut self,
        safe: usize,
        final_chunk: bool,
    ) -> Result<(Redacted, usize), RedactorError> {
        let valid_len = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(RedactorError("invalid UTF-8 input".into())),
        };
        let text = std::str::from_utf8(&self.pending[..valid_len])
            .map_err(|_| RedactorError("invalid UTF-8 input".into()))?;
        let spans = detect(text, &self.config);
        // Extend a safe boundary to the end of a match, which may otherwise be cut.
        let mut consumed = safe;
        if !final_chunk {
            for span in &spans {
                if span.start >= consumed {
                    break;
                }
                if span.start < consumed && span.end > consumed {
                    consumed = span.end;
                }
            }
        }
        if consumed > self.config.max_output_buffer {
            return Err(RedactorError("output buffer limit exceeded".into()));
        }
        let mut output = Vec::with_capacity(consumed);
        let mut detections = Vec::new();
        let mut offsets = Vec::new();
        let mut cursor = 0usize;
        for span in spans.iter().filter(|s| s.end <= consumed) {
            if span.start < cursor {
                continue;
            }
            append_segment(
                &mut output,
                &mut offsets,
                &self.pending[cursor..span.start],
                self.input_offset - self.pending.len() as u64 + cursor as u64,
                false,
                &mut self.output_offset,
            );
            let start_abs = self.input_offset - self.pending.len() as u64 + span.start as u64;
            let end_abs = self.input_offset - self.pending.len() as u64 + span.end as u64;
            output.extend(std::iter::repeat_n(self.config.mask, span.end - span.start));
            offsets.push(OffsetSegment {
                output_start: self.output_offset,
                output_end: self.output_offset + (span.end - span.start) as u64,
                input_start: start_abs,
                input_end: end_abs,
                redacted: true,
            });
            self.output_offset += (span.end - span.start) as u64;
            detections.push(Detection {
                kind: span.kind.clone(),
                start: start_abs,
                end: end_abs,
            });
            cursor = span.end;
        }
        append_segment(
            &mut output,
            &mut offsets,
            &self.pending[cursor..consumed],
            self.input_offset - self.pending.len() as u64 + cursor as u64,
            false,
            &mut self.output_offset,
        );
        if output.len() > self.config.max_output_buffer {
            return Err(RedactorError("output buffer limit exceeded".into()));
        }
        let text = String::from_utf8(output)
            .map_err(|_| RedactorError("redaction produced invalid UTF-8".into()))?;
        Ok((
            Redacted {
                text,
                detections,
                offsets,
            },
            consumed,
        ))
    }
}

#[derive(Clone)]
struct Span {
    start: usize,
    end: usize,
    kind: DetectorKind,
}

fn detect(text: &str, config: &Config) -> Vec<Span> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    if config.detect_email {
        for at in 0..bytes.len() {
            if !bytes[at].is_ascii_alphanumeric() && !matches!(bytes[at], b'.' | b'_' | b'+' | b'-')
            {
                continue;
            }
            let mut i = at;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'.' | b'_' | b'+' | b'-'))
            {
                i += 1;
            }
            if bytes.get(i) != Some(&b'@') || i == at || (at > 0 && email_local(bytes[at - 1])) {
                continue;
            }
            i += 1;
            let domain_start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'-'))
            {
                i += 1;
            }
            if i > domain_start
                && bytes[domain_start..i].contains(&b'.')
                && bytes[i.saturating_sub(1)] != b'.'
                && (i == bytes.len() || !email_domain(bytes[i]))
            {
                spans.push(Span {
                    start: at,
                    end: i,
                    kind: DetectorKind::Email,
                });
            }
        }
    }
    if config.detect_phone {
        let mut i = 0;
        while i < bytes.len() {
            if !bytes[i].is_ascii_digit() && bytes[i] != b'+' {
                i += 1;
                continue;
            }
            let start = i;
            let mut digits = 0;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'+' | b'-' | b'(' | b')' | b'.' | b' '))
            {
                if bytes[i].is_ascii_digit() {
                    digits += 1;
                }
                i += 1;
            }
            while i > start && !bytes[i - 1].is_ascii_digit() {
                i -= 1;
            }
            if digits >= 7 {
                spans.push(Span {
                    start,
                    end: i,
                    kind: DetectorKind::Phone,
                });
            }
            if i == start {
                i += 1;
            }
        }
    }
    if config.detect_secret_token {
        for prefix in [b"sk-".as_slice(), b"ghp_", b"api_"] {
            let mut from = 0;
            while let Some(relative) = find_subslice(&bytes[from..], prefix) {
                let start = from + relative;
                let mut end = start + prefix.len();
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
                {
                    end += 1;
                }
                if end - start >= prefix.len() + 8 {
                    spans.push(Span {
                        start,
                        end,
                        kind: DetectorKind::SecretToken,
                    });
                }
                from = (start + prefix.len()).max(end);
                if from >= bytes.len() {
                    break;
                }
            }
        }
    }
    spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    let mut selected: Vec<Span> = Vec::new();
    for span in spans {
        if let Some(last) = selected.last_mut() {
            if span.start < last.end {
                if span.end > last.end {
                    last.end = span.end;
                }
                continue;
            }
        }
        selected.push(span);
    }
    selected
}

fn email_local(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-')
}

fn email_domain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn append_segment(
    output: &mut Vec<u8>,
    offsets: &mut Vec<OffsetSegment>,
    bytes: &[u8],
    input_start: u64,
    redacted: bool,
    output_offset: &mut u64,
) {
    if bytes.is_empty() {
        return;
    }
    let output_start = *output_offset;
    output.extend_from_slice(bytes);
    *output_offset += bytes.len() as u64;
    offsets.push(OffsetSegment {
        output_start,
        output_end: *output_offset,
        input_start,
        input_end: input_start + bytes.len() as u64,
        redacted,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str, chunk: usize) -> Redacted {
        let mut redactor = Redactor::new(Config::default()).unwrap();
        let mut result = Redacted {
            text: String::new(),
            detections: Vec::new(),
            offsets: Vec::new(),
        };
        for part in input.as_bytes().chunks(chunk) {
            let next = redactor.feed(part).unwrap();
            result.text.push_str(&next.text);
            result.detections.extend(next.detections);
            result.offsets.extend(next.offsets);
        }
        let next = redactor.finish().unwrap();
        result.text.push_str(&next.text);
        result.detections.extend(next.detections);
        result.offsets.extend(next.offsets);
        result
    }

    #[test]
    fn chunk_boundaries_match_one_shot_and_keep_offsets() {
        let input = format!("{} Hi é alice@example.org +1 (415) 555-0134 token sk-abcdefgh12345678! {}", "x".repeat(300), "z".repeat(300));
        let expected = run(&input, input.len());
        for size in [1, 2, 3, 7, 31, 255, 256, 257, 512, input.len()] {
            let actual = run(&input, size);
            assert_eq!(actual.text, expected.text, "chunk size {size}");
            assert_eq!(actual.detections, expected.detections, "chunk size {size}");
            assert_eq!(actual.offsets.last().unwrap().input_end, input.len() as u64);
            assert_eq!(actual.offsets.last().unwrap().output_end, input.len() as u64);
        }
        assert!(expected.text.contains("*****************"));
        assert!(expected.detections.len() >= 3);
    }

    #[test]
    fn rejects_partial_utf8_and_enforces_capacity() {
        let mut r = Redactor::new(Config {
            max_lookbehind: 4,
            max_output_buffer: 4,
            ..Config::default()
        })
        .unwrap();
        assert!(r.feed(&[0xc3]).unwrap().text.is_empty());
        assert!(r.finish().is_err());
        let mut r = Redactor::new(Config {
            max_lookbehind: 2,
            max_output_buffer: 2,
            ..Config::default()
        })
        .unwrap();
        assert!(r.feed(b"12345").is_err());
    }
}
