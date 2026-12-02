//! Bounded offline DNS wire parser and response auditor.
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Config {
    pub max_packet_bytes: usize,
    pub max_records: usize,
    pub max_pointer_depth: usize,
    pub max_findings: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_packet_bytes: 65535,
            max_records: 4096,
            max_pointer_depth: 32,
            max_findings: 128,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub code: &'static str,
    pub message: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Name {
    pub value: String,
    pub start: usize,
    pub wire_len: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Question {
    pub name: Name,
    pub qtype: u16,
    pub qclass: u16,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub name: Name,
    pub rr_type: u16,
    pub class: u16,
    pub ttl: u32,
    pub rdata: Vec<u8>,
    pub rdata_offset: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Header {
    pub id: u16,
    pub flags: u16,
    pub qdcount: u16,
    pub ancount: u16,
    pub nscount: u16,
    pub arcount: u16,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Packet {
    pub header: Header,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authorities: Vec<Record>,
    pub additionals: Vec<Record>,
    pub findings: Vec<Finding>,
    pub consumed: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError {
    pub code: &'static str,
    pub offset: usize,
    pub message: String,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}: {}", self.code, self.offset, self.message)
    }
}
impl std::error::Error for ParseError {}
fn err(code: &'static str, at: usize, msg: impl Into<String>) -> ParseError {
    ParseError {
        code,
        offset: at,
        message: msg.into(),
    }
}
fn u16at(b: &[u8], p: usize) -> Result<u16, ParseError> {
    let s = b
        .get(p..p.saturating_add(2))
        .ok_or_else(|| err("truncated", p, "need 2 bytes"))?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}
fn u32at(b: &[u8], p: usize) -> Result<u32, ParseError> {
    let s = b
        .get(p..p.saturating_add(4))
        .ok_or_else(|| err("truncated", p, "need 4 bytes"))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Decodes a DNS name while keeping the original encoded span separate from pointer traversal.
pub fn decode_name(packet: &[u8], start: usize, max_depth: usize) -> Result<Name, ParseError> {
    let mut pos = start;
    let mut consumed = None;
    let mut labels = Vec::new();
    let mut seen = HashSet::new();
    let mut jumps = 0;
    loop {
        let n = *packet
            .get(pos)
            .ok_or_else(|| err("truncated_name", pos, "name extends beyond packet"))?;
        match n & 0xc0 {
            0xc0 => {
                let second = *packet.get(pos + 1).ok_or_else(|| {
                    err(
                        "truncated_pointer",
                        pos,
                        "compression pointer lacks second byte",
                    )
                })?;
                let target = ((n as usize & 0x3f) << 8) | second as usize;
                if target >= packet.len() {
                    return Err(err(
                        "pointer_out_of_bounds",
                        pos,
                        "compression target outside packet",
                    ));
                }
                if !seen.insert(target) {
                    return Err(err(
                        "pointer_loop",
                        pos,
                        "compression pointer loop detected",
                    ));
                }
                jumps += 1;
                if jumps > max_depth {
                    return Err(err(
                        "pointer_depth_exceeded",
                        pos,
                        "compression pointer depth limit exceeded",
                    ));
                }
                consumed.get_or_insert(pos + 2 - start);
                pos = target;
            }
            0x00 => {
                pos += 1;
                if n == 0 {
                    if consumed.is_none() {
                        consumed = Some(pos - start)
                    }
                    break;
                }
                if n > 63 {
                    return Err(err(
                        "invalid_label_length",
                        pos - 1,
                        "label exceeds 63 bytes",
                    ));
                }
                let end = pos
                    .checked_add(n as usize)
                    .ok_or_else(|| err("name_overflow", pos, "label length overflow"))?;
                let bytes = packet
                    .get(pos..end)
                    .ok_or_else(|| err("truncated_label", pos, "label extends beyond packet"))?;
                if bytes.iter().any(|b| *b == b'.' || *b == 0) {
                    return Err(err(
                        "invalid_label",
                        pos,
                        "label contains a prohibited byte",
                    ));
                }
                labels.push(String::from_utf8_lossy(bytes).into_owned());
                pos = end;
            }
            _ => {
                return Err(err(
                    "reserved_label_encoding",
                    pos,
                    "reserved DNS label encoding",
                ))
            }
        }
    }
    Ok(Name {
        value: if labels.is_empty() {
            ".".into()
        } else {
            format!("{}.", labels.join("."))
        },
        start,
        wire_len: consumed.unwrap_or(0),
    })
}

pub fn parse(packet: &[u8], config: &Config) -> Result<Packet, ParseError> {
    if packet.len() > config.max_packet_bytes {
        return Err(err(
            "packet_limit_exceeded",
            config.max_packet_bytes,
            "packet exceeds configured byte limit",
        ));
    }
    if packet.len() < 12 {
        return Err(err(
            "truncated_header",
            packet.len(),
            "DNS header requires 12 bytes",
        ));
    }
    let h = Header {
        id: u16at(packet, 0)?,
        flags: u16at(packet, 2)?,
        qdcount: u16at(packet, 4)?,
        ancount: u16at(packet, 6)?,
        nscount: u16at(packet, 8)?,
        arcount: u16at(packet, 10)?,
    };
    let total = h.qdcount as usize + h.ancount as usize + h.nscount as usize + h.arcount as usize;
    if total > config.max_records {
        return Err(err(
            "record_limit_exceeded",
            4,
            "declared section counts exceed configured record limit",
        ));
    }
    let mut pos = 12;
    let mut questions = Vec::new();
    for _ in 0..h.qdcount {
        let name = decode_name(packet, pos, config.max_pointer_depth)?;
        pos += name.wire_len;
        let qtype = u16at(packet, pos)?;
        let qclass = u16at(packet, pos + 2)?;
        pos += 4;
        questions.push(Question {
            name,
            qtype,
            qclass,
        });
    }
    fn records(
        packet: &[u8],
        pos: &mut usize,
        count: u16,
        cfg: &Config,
    ) -> Result<Vec<Record>, ParseError> {
        let mut out = Vec::new();
        for _ in 0..count {
            let name = decode_name(packet, *pos, cfg.max_pointer_depth)?;
            *pos = pos
                .checked_add(name.wire_len)
                .ok_or_else(|| err("offset_overflow", *pos, "name span overflow"))?;
            let rr_type = u16at(packet, *pos)?;
            let class = u16at(packet, *pos + 2)?;
            let ttl = u32at(packet, *pos + 4)?;
            let rdlen = u16at(packet, *pos + 8)? as usize;
            let data = *pos + 10;
            let end = data
                .checked_add(rdlen)
                .ok_or_else(|| err("rdata_overflow", data, "record length overflow"))?;
            let rdata = packet
                .get(data..end)
                .ok_or_else(|| err("truncated_rdata", data, "record data extends beyond packet"))?
                .to_vec();
            if rr_type == 1 && rdlen != 4 || rr_type == 28 && rdlen != 16 {
                return Err(err(
                    "invalid_address_length",
                    data,
                    "A/AAAA record has invalid RDATA length",
                ));
            }
            *pos = end;
            out.push(Record {
                name,
                rr_type,
                class,
                ttl,
                rdata,
                rdata_offset: data,
            });
        }
        Ok(out)
    }
    let answers = records(packet, &mut pos, h.ancount, config)?;
    let authorities = records(packet, &mut pos, h.nscount, config)?;
    let additionals = records(packet, &mut pos, h.arcount, config)?;
    let mut findings = Vec::new();
    let mut add = |code, msg: String| {
        if findings.len() < config.max_findings {
            findings.push(Finding { code, message: msg })
        }
    };
    if pos < packet.len() {
        add(
            "trailing_bytes",
            format!("{} bytes follow declared sections", packet.len() - pos),
        )
    }
    let response = h.flags & 0x8000 != 0;
    if response && h.flags & 0x0200 != 0 {
        add(
            "truncated_response",
            "response has TC flag; records may be incomplete".into(),
        )
    }
    if !response && (h.ancount != 0 || h.nscount != 0 || h.arcount != 0) {
        add(
            "query_has_records",
            "query declares resource records".into(),
        )
    }
    if h.flags & 0x000f != 0 && !response {
        add(
            "query_rcode_nonzero",
            "query carries a response code".into(),
        )
    }
    if response && h.qdcount == 0 {
        add(
            "response_without_question",
            "response has no question for correlation".into(),
        )
    }
    Ok(Packet {
        header: h,
        questions,
        answers,
        authorities,
        additionals,
        findings,
        consumed: pos,
    })
}

pub fn audit_response(query: &Packet, response: &Packet) -> Vec<Finding> {
    let mut findings = Vec::new();
    if response.header.flags & 0x8000 == 0 {
        findings.push(Finding {
            code: "not_a_response",
            message: "packet QR bit is not set".into(),
        });
    }
    if response.header.id != query.header.id {
        findings.push(Finding {
            code: "transaction_id_mismatch",
            message: "response ID differs from query".into(),
        });
    }
    if query.questions != response.questions {
        findings.push(Finding {
            code: "question_mismatch",
            message: "response questions do not match query".into(),
        });
    }
    if response.header.flags & 0x0200 != 0 {
        findings.push(Finding {
            code: "truncated_response",
            message: "response is marked truncated".into(),
        });
    }
    findings
}

/// Deterministic binary packets for CLI diagnostics.
pub fn synthetic_cases() -> Vec<(&'static str, Vec<u8>)> {
    let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    q.extend_from_slice(&[
        1, b'a', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0, 0, 1, 0, 1,
    ]);
    let mut compressed = q.clone();
    compressed[2] = 0x81;
    compressed[3] = 0x80;
    compressed[7] = 1;
    compressed.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
    let mut looped = vec![
        0, 1, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0x0c, 0, 1, 0, 1,
    ];
    let mut truncated = q.clone();
    truncated[2] = 0x83;
    truncated[3] = 0x80;
    let mut inconsistent = q.clone();
    inconsistent[5] = 2;
    vec![
        ("compressed", compressed),
        ("pointer_loop", std::mem::take(&mut looped)),
        ("truncated", truncated),
        ("inconsistent_counts", inconsistent),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compressed_response_parses_and_correlates() {
        let cases = synthetic_cases();
        let p = parse(&cases[0].1, &Config::default()).unwrap();
        assert_eq!(p.answers.len(), 1);
        assert_eq!(p.answers[0].name.value, "a.example.");
        assert!(audit_response(&p, &p).is_empty());
    }
    #[test]
    fn hostile_names_and_counts_fail_bounded() {
        let c = Config::default();
        let cases = synthetic_cases();
        assert_eq!(parse(&cases[1].1, &c).unwrap_err().code, "pointer_loop");
        let truncated = parse(&cases[2].1, &c).unwrap();
        assert!(truncated
            .findings
            .iter()
            .any(|f| f.code == "truncated_response"));
        assert_eq!(parse(&cases[3].1, &c).unwrap_err().code, "truncated_name");
    }
}
