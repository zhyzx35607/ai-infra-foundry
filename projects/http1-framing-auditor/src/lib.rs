//! Bounded HTTP/1 request framing parser and differential analyzer.
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Config {
    pub max_input_bytes: usize,
    pub max_line_bytes: usize,
    pub max_header_bytes: usize,
    pub max_headers: usize,
    pub max_body_bytes: usize,
    pub max_findings: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_input_bytes: 1 << 20,
            max_line_bytes: 8192,
            max_header_bytes: 65536,
            max_headers: 128,
            max_body_bytes: 1 << 20,
            max_findings: 256,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub code: &'static str,
    pub message: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub trailers: Vec<(String, String)>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseResult {
    pub requests: Vec<Request>,
    pub findings: Vec<Finding>,
    pub consumed: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Strict,
    Compatibility,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Framing {
    None,
    ContentLength(usize),
    Chunked,
    Invalid,
}

/// Incremental input accumulator. Accepted storage never exceeds max_input_bytes.
pub struct Parser {
    config: Config,
    input: Vec<u8>,
    overflow: bool,
    finished: bool,
}
impl Parser {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            input: Vec::new(),
            overflow: false,
            finished: false,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) {
        if self.finished {
            return;
        }
        let remain = self.config.max_input_bytes.saturating_sub(self.input.len());
        let n = remain.min(bytes.len());
        self.input.extend_from_slice(&bytes[..n]);
        if n < bytes.len() {
            self.overflow = true;
        }
    }
    pub fn finish(&mut self) -> ParseResult {
        self.finished = true;
        let mut out = parse(&self.input, &self.config);
        if self.overflow && out.findings.len() < self.config.max_findings {
            out.findings.push(Finding {
                code: "input_limit_exceeded",
                message: format!("input exceeded {} byte limit", self.config.max_input_bytes),
            });
        }
        out
    }
}

fn line(data: &[u8], pos: &mut usize, limit: usize) -> Result<Vec<u8>, &'static str> {
    let tail = &data[*pos..];
    let Some(i) = tail.windows(2).position(|w| w == b"\r\n") else {
        if tail.len() > limit {
            return Err("line_limit_exceeded");
        }
        return Err("truncated_line");
    };
    if i > limit {
        return Err("line_limit_exceeded");
    }
    let v = tail[..i].to_vec();
    *pos += i + 2;
    Ok(v)
}
fn parse_fields(raw: &[u8]) -> Result<(String, String), &'static str> {
    if raw.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
        return Err("obsolete_fold");
    }
    let i = raw
        .iter()
        .position(|b| *b == b':')
        .ok_or("malformed_header")?;
    let name = &raw[..i];
    if name.is_empty()
        || !name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
    {
        return Err("invalid_header_name");
    }
    let value = raw[i + 1..]
        .iter()
        .copied()
        .filter(|b| *b != b'\r' && *b != b'\n')
        .collect::<Vec<_>>();
    let value = String::from_utf8_lossy(&value).trim().to_owned();
    Ok((String::from_utf8_lossy(name).to_ascii_lowercase(), value))
}
fn framing(headers: &[(String, String)], profile: Profile, findings: &mut Vec<Finding>) -> Framing {
    let cls: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    let tes: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k == "transfer-encoding")
        .map(|(_, v)| v.as_str())
        .collect();
    let mut lengths = Vec::new();
    for s in cls {
        for p in s.split(',') {
            match p.trim().parse::<usize>() {
                Ok(n) => lengths.push(n),
                Err(_) => {
                    findings.push(Finding {
                        code: "invalid_content_length",
                        message: "Content-Length is not a valid unsigned decimal".into(),
                    });
                    return Framing::Invalid;
                }
            }
        }
    }
    let cl = if lengths.is_empty() {
        None
    } else if lengths.iter().all(|x| *x == lengths[0]) {
        Some(lengths[0])
    } else {
        findings.push(Finding {
            code: "conflicting_content_length",
            message: "multiple Content-Length values disagree".into(),
        });
        if profile == Profile::Strict {
            return Framing::Invalid;
        }
        lengths.first().copied()
    };
    let te = tes
        .iter()
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    if cl.is_some() && !te.is_empty() {
        findings.push(Finding {
            code: "content_length_with_transfer_encoding",
            message: "request contains both Content-Length and Transfer-Encoding".into(),
        });
        if profile == Profile::Strict {
            return Framing::Invalid;
        }
    }
    if !te.is_empty() {
        if te.last().map(String::as_str) == Some("chunked") {
            if te.iter().filter(|x| x.as_str() == "chunked").count() != 1 {
                findings.push(Finding {
                    code: "invalid_transfer_encoding",
                    message: "chunked coding must occur exactly once".into(),
                });
                return Framing::Invalid;
            }
            return Framing::Chunked;
        }
        if profile == Profile::Compatibility {
            return Framing::None;
        }
        findings.push(Finding {
            code: "unsupported_transfer_encoding",
            message: "final transfer coding is not chunked".into(),
        });
        return Framing::Invalid;
    }
    cl.map(Framing::ContentLength).unwrap_or(Framing::None)
}
fn parse(data: &[u8], c: &Config) -> ParseResult {
    let (mut pos, mut reqs, mut findings, mut header_bytes) =
        (0usize, Vec::new(), Vec::new(), 0usize);
    let report = |findings: &mut Vec<Finding>, code: &'static str, msg: String| {
        if findings.len() < c.max_findings {
            findings.push(Finding { code, message: msg })
        }
    };
    while pos < data.len() && reqs.len() < c.max_findings {
        let start = pos;
        let sl = match line(data, &mut pos, c.max_line_bytes) {
            Ok(x) => x,
            Err(e) => {
                report(
                    &mut findings,
                    e,
                    "invalid or incomplete request line".into(),
                );
                break;
            }
        };
        let parts = sl.split(|b| *b == b' ').collect::<Vec<_>>();
        if parts.len() != 3 || parts.iter().any(|p| p.is_empty()) {
            report(
                &mut findings,
                "invalid_start_line",
                "request line must contain method, target, and version".into(),
            );
            break;
        }
        let (method, target, version) = (
            String::from_utf8_lossy(parts[0]).into_owned(),
            String::from_utf8_lossy(parts[1]).into_owned(),
            String::from_utf8_lossy(parts[2]).into_owned(),
        );
        if !version.starts_with("HTTP/1.") {
            report(
                &mut findings,
                "invalid_http_version",
                "unsupported HTTP version".into(),
            );
            break;
        }
        let (mut headers, mut done) = (Vec::new(), false);
        while !done {
            let h = match line(data, &mut pos, c.max_line_bytes) {
                Ok(x) => x,
                Err(e) => {
                    report(&mut findings, e, "invalid or incomplete header line".into());
                    return ParseResult {
                        requests: reqs,
                        findings,
                        consumed: pos,
                    };
                }
            };
            header_bytes = header_bytes.saturating_add(h.len() + 2);
            if header_bytes > c.max_header_bytes {
                report(
                    &mut findings,
                    "header_bytes_exceeded",
                    "header section exceeds configured bound".into(),
                );
                return ParseResult {
                    requests: reqs,
                    findings,
                    consumed: pos,
                };
            }
            if h.is_empty() {
                done = true;
                continue;
            }
            if headers.len() >= c.max_headers {
                report(
                    &mut findings,
                    "header_count_exceeded",
                    "header count exceeds configured bound".into(),
                );
                return ParseResult {
                    requests: reqs,
                    findings,
                    consumed: pos,
                };
            }
            match parse_fields(&h) {
                Ok(v) => headers.push(v),
                Err(e) => {
                    report(&mut findings, e, "header is malformed or folded".into());
                    return ParseResult {
                        requests: reqs,
                        findings,
                        consumed: pos,
                    };
                }
            }
        }
        let mut local = Vec::new();
        let frame = framing(&headers, Profile::Strict, &mut local);
        findings.extend(
            local
                .into_iter()
                .take(c.max_findings.saturating_sub(findings.len())),
        );
        let mut body = Vec::new();
        let mut trailers = Vec::new();
        match frame {
            Framing::ContentLength(n) => {
                if n > c.max_body_bytes {
                    report(
                        &mut findings,
                        "body_limit_exceeded",
                        "declared body exceeds configured bound".into(),
                    );
                    break;
                }
                if n > data.len().saturating_sub(pos) {
                    report(
                        &mut findings,
                        "truncated_body",
                        "Content-Length body is incomplete".into(),
                    );
                    break;
                }
                body.extend_from_slice(&data[pos..pos + n]);
                pos += n;
            }
            Framing::Chunked => loop {
                let l = match line(data, &mut pos, c.max_line_bytes) {
                    Ok(x) => x,
                    Err(e) => {
                        report(&mut findings, e, "invalid chunk size line".into());
                        return ParseResult {
                            requests: reqs,
                            findings,
                            consumed: pos,
                        };
                    }
                };
                let size_text = l.split(|b| *b == b';').next().unwrap_or(&[]);
                let size =
                    match usize::from_str_radix(std::str::from_utf8(size_text).unwrap_or(""), 16) {
                        Ok(n) => n,
                        Err(_) => {
                            report(
                                &mut findings,
                                "invalid_chunk_size",
                                "chunk size is not hexadecimal".into(),
                            );
                            return ParseResult {
                                requests: reqs,
                                findings,
                                consumed: pos,
                            };
                        }
                    };
                if size > c.max_body_bytes.saturating_sub(body.len()) {
                    report(
                        &mut findings,
                        "body_limit_exceeded",
                        "chunked body exceeds configured bound".into(),
                    );
                    return ParseResult {
                        requests: reqs,
                        findings,
                        consumed: pos,
                    };
                }
                if size == 0 {
                    loop {
                        let t = match line(data, &mut pos, c.max_line_bytes) {
                            Ok(x) => x,
                            Err(e) => {
                                report(&mut findings, e, "invalid trailer line".into());
                                return ParseResult {
                                    requests: reqs,
                                    findings,
                                    consumed: pos,
                                };
                            }
                        };
                        if t.is_empty() {
                            break;
                        }
                        match parse_fields(&t) {
                            Ok(x) => trailers.push(x),
                            Err(e) => {
                                report(&mut findings, e, "invalid trailer".into());
                                return ParseResult {
                                    requests: reqs,
                                    findings,
                                    consumed: pos,
                                };
                            }
                        }
                    }
                    break;
                }
                if size > data.len().saturating_sub(pos) || data.len() - pos - size < 2 {
                    report(
                        &mut findings,
                        "truncated_chunk",
                        "chunk data is incomplete".into(),
                    );
                    return ParseResult {
                        requests: reqs,
                        findings,
                        consumed: pos,
                    };
                }
                body.extend_from_slice(&data[pos..pos + size]);
                pos += size;
                if &data[pos..pos + 2] != b"\r\n" {
                    report(
                        &mut findings,
                        "invalid_chunk_terminator",
                        "chunk data must end in CRLF".into(),
                    );
                    return ParseResult {
                        requests: reqs,
                        findings,
                        consumed: pos,
                    };
                }
                pos += 2;
            },
            Framing::None => {}
            Framing::Invalid => break,
        }
        reqs.push(Request {
            method,
            target,
            version,
            headers,
            body,
            trailers,
        });
        if pos == start {
            break;
        }
    }
    ParseResult {
        requests: reqs,
        findings,
        consumed: pos,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Differential {
    pub code: &'static str,
    pub strict_boundary: Option<usize>,
    pub compatibility_boundary: Option<usize>,
    pub explanation: String,
}
/// Calculate boundaries under two common policies from a complete request prefix.
pub fn analyze_differential(
    headers: &[(String, String)],
    body_available: usize,
) -> (Framing, Framing, Vec<Differential>) {
    let mut fs = Vec::new();
    let strict = framing(headers, Profile::Strict, &mut fs);
    let compat = framing(headers, Profile::Compatibility, &mut fs);
    let boundary = |f: &Framing| match f {
        Framing::None => Some(0),
        Framing::ContentLength(n) => Some(*n),
        Framing::Chunked => None,
        Framing::Invalid => None,
    };
    let a = boundary(&strict);
    let b = boundary(&compat);
    let mut ds = Vec::new();
    if strict != compat && (a != b || strict == Framing::Invalid) {
        ds.push(Differential {
            code: "FRAMING_DIFFERENTIAL",
            strict_boundary: a.map(|x| x.min(body_available)),
            compatibility_boundary: b.map(|x| x.min(body_available)),
            explanation: "strict and compatibility policies select different request framing"
                .into(),
        });
    }
    (strict, compat, ds)
}

pub fn synthetic_cases() -> BTreeMap<&'static str, &'static [u8]> {
    let mut m = BTreeMap::new();
    m.insert("cl_te",b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n" as &'static [u8]);
    m.insert(
        "conflicting_cl",
        b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nContent-Length: 5\r\n\r\nabcde"
            as &'static [u8],
    );
    m.insert(
        "chunked",
        b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
            as &'static [u8],
    );
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_chunked_and_pipelined_requests() {
        let x=b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\nX-End: yes\r\n\r\nGET /next HTTP/1.1\r\n\r\n";
        let mut p = Parser::new(Config::default());
        for c in x.chunks(3) {
            p.feed(c)
        }
        let r = p.finish();
        assert_eq!(r.requests.len(), 2);
        assert_eq!(r.requests[0].body, b"abc");
        assert_eq!(r.requests[0].trailers[0].0, "x-end");
    }
    #[test]
    fn caps_input_and_flags_ambiguous_framing() {
        let c = Config {
            max_input_bytes: 24,
            ..Config::default()
        };
        let mut p = Parser::new(c);
        p.feed(&vec![b'A'; 100000]);
        let r = p.finish();
        assert!(r.consumed <= 24);
        assert!(r.findings.iter().any(|x| x.code == "input_limit_exceeded"));
        let mut f = Vec::new();
        let h = vec![
            ("content-length".into(), "4".into()),
            ("transfer-encoding".into(), "chunked".into()),
        ];
        assert_eq!(framing(&h, Profile::Strict, &mut f), Framing::Invalid);
        assert_eq!(
            framing(&h, Profile::Compatibility, &mut Vec::new()),
            Framing::Chunked
        );
    }
}
