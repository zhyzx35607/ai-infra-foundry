use std::fmt;

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_parts: usize,
    pub max_header_bytes: usize,
    pub max_header_count: usize,
    pub max_field_bytes: usize,
    pub max_part_bytes: u64,
    pub max_total_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_parts: 128,
            max_header_bytes: 16384,
            max_header_count: 64,
            max_field_bytes: 8192,
            max_part_bytes: 1 << 30,
            max_total_bytes: 4 << 30,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidBoundary,
    Malformed,
    MalformedHeader,
    DuplicateField(String),
    OversizedField(String),
    TooManyHeaders,
    TooManyParts,
    PartTooLarge,
    TotalTooLarge,
    TruncatedBoundary,
    TruncatedHeaders,
    MissingFinalBoundary,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

/// Incremental parser. Body bytes are delivered synchronously and are never retained.
pub struct Parser<F> {
    marker: Vec<u8>,
    start: Vec<u8>,
    limits: Limits,
    emit: F,
    state: State,
    pending: Vec<u8>,
    headers: Vec<u8>,
    parsed_headers: Vec<(String, String)>,
    part_bytes: u64,
    total_bytes: u64,
    parts: usize,
    peak_buffered: usize,
    ended: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Start,
    Headers,
    Body,
    Done,
}
impl<F: FnMut(&[(String, String)], &[u8])> Parser<F> {
    pub fn new(boundary: &str, limits: Limits, emit: F) -> Result<Self, Error> {
        if boundary.is_empty()
            || boundary.len() > 70
            || !boundary.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::InvalidBoundary);
        }
        Ok(Self {
            marker: format!("\r\n--{boundary}").into_bytes(),
            start: format!("--{boundary}\r\n").into_bytes(),
            limits,
            emit,
            state: State::Start,
            pending: Vec::new(),
            headers: Vec::new(),
            parsed_headers: Vec::new(),
            part_bytes: 0,
            total_bytes: 0,
            parts: 0,
            peak_buffered: 0,
            ended: false,
        })
    }
    pub fn peak_buffered(&self) -> usize {
        self.peak_buffered
    }
    pub fn parts_seen(&self) -> usize {
        self.parts
    }
    pub fn bytes_seen(&self) -> u64 {
        self.total_bytes
    }
    pub fn feed(&mut self, input: &[u8]) -> Result<(), Error> {
        if self.ended {
            return Err(Error::Malformed);
        }
        for &b in input {
            if self.state == State::Done {
                self.pending.push(b);
                if b"\r\n".starts_with(&self.pending) {
                    if self.pending == b"\r\n" {
                        self.pending.clear();
                    }
                    continue;
                }
                return Err(Error::Malformed);
            }
            match self.state {
                State::Start => {
                    self.pending.push(b);
                    self.track();
                    if !self.start.starts_with(&self.pending) {
                        return Err(Error::Malformed);
                    }
                    if self.pending == self.start {
                        self.pending.clear();
                        self.state = State::Headers
                    }
                }
                State::Headers => {
                    self.headers.push(b);
                    self.track();
                    if self.headers.len() > self.limits.max_header_bytes {
                        return Err(Error::TooManyHeaders);
                    }
                    if self.headers.ends_with(b"\r\n\r\n") || self.headers == b"\r\n" {
                        self.parse_headers()?;
                        self.headers.clear();
                        self.parts += 1;
                        if self.parts > self.limits.max_parts {
                            return Err(Error::TooManyParts);
                        }
                        self.state = State::Body
                    }
                }
                State::Body => {
                    self.pending.push(b);
                    self.track();
                    self.drain_body()?
                }
                State::Done => return Err(Error::Malformed),
            }
        }
        Ok(())
    }
    fn track(&mut self) {
        self.peak_buffered = self
            .peak_buffered
            .max(self.pending.len() + self.headers.len())
    }
    fn parse_headers(&mut self) -> Result<(), Error> {
        let block = &self.headers[..self.headers.len() - 2];
        for line in block.split(|b| *b == b'\n') {
            let line = if line.is_empty() {
                line
            } else {
                line.strip_suffix(b"\r").ok_or(Error::MalformedHeader)?
            };
            if line.is_empty() {
                continue;
            }
            if self.parsed_headers.len() >= self.limits.max_header_count {
                return Err(Error::TooManyHeaders);
            }
            let colon = line
                .iter()
                .position(|b| *b == b':')
                .ok_or(Error::MalformedHeader)?;
            if colon == 0
                || line[..colon]
                    .iter()
                    .any(|b| !b.is_ascii_alphanumeric() && *b != b'-')
            {
                return Err(Error::MalformedHeader);
            }
            let name = std::str::from_utf8(&line[..colon])
                .map_err(|_| Error::MalformedHeader)?
                .to_ascii_lowercase();
            let val = trim(&line[colon + 1..]);
            if val.len() > self.limits.max_field_bytes {
                return Err(Error::OversizedField(name));
            }
            let value = std::str::from_utf8(val)
                .map_err(|_| Error::MalformedHeader)?
                .to_string();
            if self.parsed_headers.iter().any(|(n, _)| n == &name) {
                return Err(Error::DuplicateField(name));
            }
            self.parsed_headers.push((name, value));
        }
        Ok(())
    }
    fn drain_body(&mut self) -> Result<(), Error> {
        loop {
            if let Some(i) = find(&self.pending, &self.marker) {
                let tail = &self.pending[i + self.marker.len()..];
                let final_ok =
                    tail.starts_with(b"--") && (tail.len() == 2 || tail.starts_with(b"--\r\n"));
                let next_ok = tail.starts_with(b"\r\n");
                let partial = (b"--".starts_with(tail) && tail.len() < 2)
                    || (b"\r\n".starts_with(tail) && tail.len() < 2)
                    || (tail == b"--\r");
                if partial {
                    self.track();
                    return Ok(());
                }
                if final_ok || next_ok {
                    let data = self.pending[..i].to_vec();
                    self.deliver(&data)?;
                    self.pending.drain(..i + self.marker.len());
                    if final_ok {
                        self.pending.drain(..2);
                        if self.pending.starts_with(b"\r\n") {
                            self.pending.drain(..2);
                        }
                        self.state = State::Done;
                        self.parsed_headers.clear();
                        return Ok(());
                    }
                    self.pending.drain(..2);
                    self.next_part();
                    continue;
                }
                let data = self.pending[..=i].to_vec();
                self.pending.drain(..=i);
                self.deliver(&data)?;
                continue;
            }
            let keep = self.marker.len() + 3;
            if self.pending.len() > keep {
                let n = self.pending.len() - keep;
                let data = self.pending[..n].to_vec();
                self.pending.drain(..n);
                self.deliver(&data)?
            }
            self.track();
            return Ok(());
        }
    }
    fn deliver(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.is_empty() {
            return Ok(());
        }
        let n = u64::try_from(data.len()).map_err(|_| Error::TotalTooLarge)?;
        self.part_bytes = self.part_bytes.checked_add(n).ok_or(Error::PartTooLarge)?;
        self.total_bytes = self
            .total_bytes
            .checked_add(n)
            .ok_or(Error::TotalTooLarge)?;
        if self.part_bytes > self.limits.max_part_bytes {
            return Err(Error::PartTooLarge);
        }
        if self.total_bytes > self.limits.max_total_bytes {
            return Err(Error::TotalTooLarge);
        }
        (self.emit)(&self.parsed_headers, data);
        Ok(())
    }
    fn next_part(&mut self) {
        self.parsed_headers.clear();
        self.headers.clear();
        self.part_bytes = 0;
        self.state = State::Headers
    }
    pub fn finish(&mut self) -> Result<(), Error> {
        self.ended = true;
        if self.state == State::Done {
            return Ok(());
        }
        if self.state == State::Body {
            self.drain_body()?
        }
        if !self.pending.is_empty() {
            return Err(Error::TruncatedBoundary);
        }
        if self.state == State::Headers {
            return Err(Error::TruncatedHeaders);
        }
        Err(Error::MissingFinalBoundary)
    }
}
fn trim(mut b: &[u8]) -> &[u8] {
    while b.first().is_some_and(u8::is_ascii_whitespace) {
        b = &b[1..]
    }
    while b.last().is_some_and(u8::is_ascii_whitespace) {
        b = &b[..b.len() - 1]
    }
    b
}
fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}
/// Convenience collector for small inputs; use `Parser` to stream uploads.
pub fn parse(input: &[u8], boundary: &str, limits: Limits) -> Result<Vec<Part>, Error> {
    let mut parts: Vec<Part> = Vec::new();
    {
        let mut p = Parser::new(boundary, limits, |h, d| {
            if parts.last().is_none_or(|x| x.headers != h) {
                parts.push(Part {
                    headers: h.to_vec(),
                    body: Vec::new(),
                })
            }
            parts
                .last_mut()
                .expect("part added")
                .body
                .extend_from_slice(d)
        })?;
        p.feed(input)?;
        p.finish()?;
    }
    Ok(parts)
}
#[cfg(test)]
mod tests {
    use super::*;
    const FIX: &[u8] =
        b"--xyz\r\nX-A: one\r\n\r\na\r\n--xyz\r\nX-A: two\r\n\r\nbinary\0data\r\n--xyz--\r\n";
    #[test]
    fn chunks_equivalent_and_bounded() {
        let expected = parse(FIX, "xyz", Limits::default()).unwrap();
        for size in 1..=FIX.len() + 20 {
            let mut got = Vec::new();
            let mut p = Parser::new("xyz", Limits::default(), |h, d| {
                if got.last().is_none_or(|x: &Part| x.headers != h) {
                    got.push(Part {
                        headers: h.to_vec(),
                        body: vec![],
                    })
                }
                got.last_mut().unwrap().body.extend_from_slice(d)
            })
            .unwrap();
            for c in FIX.chunks(size) {
                p.feed(c).unwrap()
            }
            let peak = p.peak_buffered();
            p.finish().unwrap();
            drop(p);
            assert_eq!(got, expected);
            assert!(peak <= 16384 + 16)
        }
    }
    #[test]
    fn rejects_limits_and_truncation() {
        let l = Limits {
            max_part_bytes: 2,
            ..Limits::default()
        };
        assert_eq!(
            parse(b"--x\r\n\r\nabc\r\n--x--", "x", l),
            Err(Error::PartTooLarge)
        );
        assert_eq!(
            parse(b"--x\r\n\r\na\r\n--x", "x", Limits::default()),
            Err(Error::TruncatedBoundary)
        );
        assert_eq!(
            parse(b"--x\r\nBroken\r\n\r\na\r\n--x--", "x", Limits::default()),
            Err(Error::MalformedHeader)
        )
    }
}
