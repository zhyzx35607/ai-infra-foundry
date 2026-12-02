use std::fmt;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_parts: usize,
    pub max_field_bytes: usize,
    pub max_aggregate_bytes: usize,
    pub max_boundary_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024,
            max_parts: 1024,
            max_field_bytes: 64 * 1024 * 1024,
            max_aggregate_bytes: 256 * 1024 * 1024,
            max_boundary_bytes: 200,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParserError {
    InvalidBoundary,
    InvalidFraming(&'static str),
    Limit(&'static str),
    Incomplete,
    AlreadyFinished,
}
impl fmt::Display for ParserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBoundary => f.write_str("invalid boundary"),
            Self::InvalidFraming(s) | Self::Limit(s) => f.write_str(s),
            Self::Incomplete => f.write_str("incomplete multipart body"),
            Self::AlreadyFinished => f.write_str("parser already finished"),
        }
    }
}
impl std::error::Error for ParserError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    PartBegin { headers: &'a [u8] },
    Data(&'a [u8]),
    PartEnd,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Paused,
    Complete,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedResult {
    pub consumed: usize,
    pub status: Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Opening,
    Headers,
    Body,
    Suffix,
    FinalCrlf,
    Done,
    Failed,
}

pub struct Parser {
    boundary: Vec<u8>,
    marker: Vec<u8>,
    limits: Limits,
    state: State,
    paused: bool,
    header: Vec<u8>,
    pending: Vec<u8>,
    opening: Vec<u8>,
    suffix: Vec<u8>,
    parts: usize,
    field_bytes: usize,
    aggregate: usize,
}
impl Parser {
    pub fn new(boundary: &[u8], limits: Limits) -> Result<Self, ParserError> {
        if boundary.is_empty()
            || boundary.len() > limits.max_boundary_bytes
            || boundary.iter().any(|b| *b < 0x21 || *b > 0x7e)
        {
            return Err(ParserError::InvalidBoundary);
        }
        let mut marker = b"\r\n--".to_vec();
        marker.extend_from_slice(boundary);
        Ok(Self {
            boundary: boundary.to_vec(),
            marker,
            limits,
            state: State::Opening,
            paused: false,
            header: Vec::new(),
            pending: Vec::new(),
            opening: Vec::new(),
            suffix: Vec::new(),
            parts: 0,
            field_bytes: 0,
            aggregate: 0,
        })
    }
    pub fn status(&self) -> Status {
        if self.paused {
            return Status::Paused;
        }
        match self.state {
            State::Opening | State::Headers | State::Body | State::Suffix | State::FinalCrlf => {
                Status::Ready
            }
            State::Done => Status::Complete,
            State::Failed => Status::Failed,
        }
    }
    pub fn buffered_bytes(&self) -> usize {
        self.header.len() + self.pending.len() + self.opening.len() + self.suffix.len()
    }
    pub fn pause(&mut self) -> Status {
        if self.state == State::Done {
            Status::Complete
        } else if self.state == State::Failed {
            Status::Failed
        } else {
            self.paused = true;
            Status::Paused
        }
    }
    pub fn resume(&mut self) -> Status {
        self.paused = false;
        self.status()
    }
    fn fail(&mut self, e: ParserError) -> ParserError {
        self.state = State::Failed;
        e
    }
    pub fn feed<F>(&mut self, input: &[u8], mut emit: F) -> Result<FeedResult, ParserError>
    where
        F: for<'event> FnMut(Event<'event>) -> bool,
    {
        if self.state == State::Failed {
            return Err(ParserError::AlreadyFinished);
        }
        if self.paused {
            return Ok(FeedResult {
                consumed: 0,
                status: Status::Paused,
            });
        }
        if self.state == State::Done {
            if input.is_empty() {
                return Ok(FeedResult {
                    consumed: 0,
                    status: Status::Complete,
                });
            }
            return Err(ParserError::AlreadyFinished);
        }
        let mut i = 0;
        while i < input.len() {
            match self.state {
                State::Opening => {
                    let mut expected = b"--".to_vec();
                    expected.extend_from_slice(&self.boundary);
                    expected.extend_from_slice(b"\r\n");
                    self.opening.push(input[i]);
                    i += 1;
                    if !expected.starts_with(&self.opening) {
                        return Err(
                            self.fail(ParserError::InvalidFraming("invalid opening boundary"))
                        );
                    }
                    if self.opening.len() == expected.len() {
                        self.state = State::Headers;
                    }
                }
                State::Headers => {
                    self.header.push(input[i]);
                    i += 1;
                    if self.header.len() > self.limits.max_header_bytes {
                        return Err(self.fail(ParserError::Limit("header byte limit exceeded")));
                    }
                    if self.header.ends_with(b"\r\n\r\n") {
                        self.parts += 1;
                        if self.parts > self.limits.max_parts {
                            return Err(self.fail(ParserError::Limit("part count limit exceeded")));
                        }
                        let hs = &self.header[..self.header.len() - 4];
                        if !valid_headers(hs) {
                            return Err(
                                self.fail(ParserError::InvalidFraming("malformed part headers"))
                            );
                        }
                        let keep_going = emit(Event::PartBegin { headers: hs });
                        self.header.clear();
                        self.state = State::Body;
                        if !keep_going {
                            self.paused = true;
                            return Ok(FeedResult {
                                consumed: i,
                                status: Status::Paused,
                            });
                        }
                    }
                }
                State::Body => {
                    self.pending.push(input[i]);
                    i += 1;
                    let m = self.marker.len();
                    if self.pending.len() >= m {
                        let at = self.pending.len() - m;
                        if self.pending[at..] == self.marker {
                            if at > 0 {
                                let n = at;
                                self.account(n)?;
                                if !emit(Event::Data(&self.pending[..n])) {
                                    self.pending.drain(..n);
                                    self.paused = true;
                                    return Ok(FeedResult {
                                        consumed: i,
                                        status: Status::Paused,
                                    });
                                }
                            }
                            self.pending.drain(..m);
                            self.state = State::Suffix;
                            self.suffix.clear();
                            if !emit(Event::PartEnd) {
                                self.paused = true;
                                return Ok(FeedResult {
                                    consumed: i,
                                    status: Status::Paused,
                                });
                            }
                        } else {
                            // Retain only the longest suffix that could begin a delimiter.
                            let keep = longest_prefix_suffix(&self.pending, &self.marker);
                            let n = self.pending.len() - keep;
                            if n > 0 {
                                self.account(n)?;
                                if !emit(Event::Data(&self.pending[..n])) {
                                    self.pending.drain(..n);
                                    self.paused = true;
                                    return Ok(FeedResult {
                                        consumed: i,
                                        status: Status::Paused,
                                    });
                                }
                                self.pending.drain(..n);
                            }
                        }
                    }
                }
                State::Suffix => {
                    self.suffix.push(input[i]);
                    i += 1;
                    if self.suffix == b"\r\n" {
                        self.field_bytes = 0;
                        self.suffix.clear();
                        self.state = State::Headers;
                    } else if self.suffix == b"--" {
                        self.field_bytes = 0;
                        self.suffix.clear();
                        self.state = State::FinalCrlf;
                    } else if !b"\r\n".starts_with(&self.suffix) && !b"--".starts_with(&self.suffix)
                    {
                        return Err(
                            self.fail(ParserError::InvalidFraming("invalid boundary terminator"))
                        );
                    }
                }
                State::FinalCrlf => {
                    self.suffix.push(input[i]);
                    i += 1;
                    if self.suffix == b"\r" {
                        continue;
                    }
                    if self.suffix == b"\r\n" {
                        self.suffix.clear();
                    } else {
                        return Err(self.fail(ParserError::InvalidFraming(
                            "invalid terminal boundary ending",
                        )));
                    }
                    if i < input.len() {
                        return Err(
                            self.fail(ParserError::InvalidFraming("bytes after terminal boundary"))
                        );
                    }
                    self.state = State::Done;
                    if !emit(Event::Complete) {
                        self.paused = true;
                        return Ok(FeedResult {
                            consumed: i,
                            status: Status::Paused,
                        });
                    }
                    return Ok(FeedResult {
                        consumed: i,
                        status: Status::Complete,
                    });
                }
                State::Done | State::Failed => break,
            }
        }
        Ok(FeedResult {
            consumed: i,
            status: self.status(),
        })
    }
    fn account(&mut self, n: usize) -> Result<(), ParserError> {
        self.field_bytes = self
            .field_bytes
            .checked_add(n)
            .ok_or(ParserError::Limit("field size overflow"))?;
        self.aggregate = self
            .aggregate
            .checked_add(n)
            .ok_or(ParserError::Limit("aggregate size overflow"))?;
        if self.field_bytes > self.limits.max_field_bytes {
            return Err(self.fail(ParserError::Limit("field byte limit exceeded")));
        }
        if self.aggregate > self.limits.max_aggregate_bytes {
            return Err(self.fail(ParserError::Limit("aggregate byte limit exceeded")));
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<(), ParserError> {
        if self.state == State::Done {
            return Ok(());
        }
        if self.state == State::Failed {
            return Err(ParserError::AlreadyFinished);
        }
        self.state = State::Failed;
        Err(ParserError::Incomplete)
    }
    pub fn boundary(&self) -> &[u8] {
        &self.boundary
    }
}
fn valid_headers(h: &[u8]) -> bool {
    if h.is_empty() {
        return false;
    }
    h.split(|b| *b == b'\n').all(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        !line.is_empty()
            && line
                .iter()
                .all(|b| *b == b'\t' || (0x20..=0x7e).contains(b))
            && line.contains(&b':')
    })
}
fn longest_prefix_suffix(data: &[u8], marker: &[u8]) -> usize {
    (1..=data.len().min(marker.len() - 1))
        .rev()
        .find(|n| data[data.len() - n..] == marker[..*n])
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    const BODY: &[u8] =
        b"--abc\r\nContent-Disposition: form-data; name=\"x\"\r\n\r\nhello world\r\n--abc--\r\n";
    fn run(chunks: &[usize]) -> (Vec<Vec<u8>>, Vec<String>) {
        let mut p = Parser::new(b"abc", Limits::default()).unwrap();
        let mut payload = Vec::new();
        let mut ev = Vec::new();
        let mut start = 0;
        for size in chunks {
            let end = (start + size).min(BODY.len());
            let input = &BODY[start..end];
            let _ = p
                .feed(input, |e| {
                    match e {
                        Event::Data(b) => payload.push(b.to_vec()),
                        Event::PartBegin { .. } => ev.push("begin".into()),
                        Event::PartEnd => ev.push("end".into()),
                        Event::Complete => ev.push("complete".into()),
                    };
                    true
                })
                .unwrap();
            start = end;
            if start == BODY.len() {
                break;
            }
        }
        if start < BODY.len() {
            let _ = p
                .feed(&BODY[start..], |e| {
                    match e {
                        Event::Data(b) => payload.push(b.to_vec()),
                        Event::PartBegin { .. } => ev.push("begin".into()),
                        Event::PartEnd => ev.push("end".into()),
                        Event::Complete => ev.push("complete".into()),
                    };
                    true
                })
                .unwrap();
        }
        assert_eq!(p.finish(), Ok(()));
        (payload, ev)
    }
    #[test]
    fn every_single_split_matches_expected_events() {
        for split in 0..=BODY.len() {
            let (data, ev) = run(&[split, BODY.len() - split]);
            assert_eq!(data.concat(), b"hello world");
            assert_eq!(ev, ["begin", "end", "complete"]);
        }
    }
    #[test]
    fn rejects_bad_terminator_and_enforces_budgets() {
        let mut p = Parser::new(b"abc", Limits::default()).unwrap();
        let bad = b"--abc\r\nX: y\r\n\r\nx\r\n--abcZZ";
        assert!(p.feed(bad, |_| true).is_err());
        let limits = Limits {
            max_field_bytes: 1,
            ..Limits::default()
        };
        let mut p = Parser::new(b"abc", limits).unwrap();
        assert!(p
            .feed(b"--abc\r\nX: y\r\n\r\nxy\r\n--abc--", |_| true)
            .is_err());
    }

    #[test]
    fn enforces_remaining_limits_and_resumes_after_backpressure() {
        let limits = Limits {
            max_boundary_bytes: 2,
            ..Limits::default()
        };
        assert_eq!(
            Parser::new(b"abc", limits).err().unwrap(),
            ParserError::InvalidBoundary
        );

        let limits = Limits {
            max_header_bytes: 3,
            ..Limits::default()
        };
        let mut parser = Parser::new(b"a", limits).unwrap();
        assert!(parser.feed(b"--a\r\nX: y\r\n\r\n", |_| true).is_err());

        let limits = Limits {
            max_parts: 1,
            ..Limits::default()
        };
        let mut parser = Parser::new(b"a", limits).unwrap();
        let two_parts = b"--a\r\nX: y\r\n\r\nx\r\n--a\r\nX: y\r\n\r\ny\r\n--a--\r\n";
        assert!(parser.feed(two_parts, |_| true).is_err());

        let limits = Limits {
            max_field_bytes: 8,
            max_aggregate_bytes: 1,
            ..Limits::default()
        };
        let mut parser = Parser::new(b"a", limits).unwrap();
        assert!(parser
            .feed(b"--a\r\nX: y\r\n\r\nxy\r\n--a--\r\n", |_| true)
            .is_err());

        let mut parser = Parser::new(b"abc", Limits::default()).unwrap();
        let paused = parser
            .feed(BODY, |event| !matches!(event, Event::PartBegin { .. }))
            .unwrap();
        assert_eq!(paused.status, Status::Paused);
        assert_eq!(
            parser
                .feed(&BODY[paused.consumed..], |_| true)
                .unwrap()
                .consumed,
            0
        );
        assert_eq!(parser.resume(), Status::Ready);
        assert_eq!(
            parser
                .feed(&BODY[paused.consumed..], |_| true)
                .unwrap()
                .status,
            Status::Complete
        );
    }
}
