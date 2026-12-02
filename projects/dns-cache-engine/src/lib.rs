use serde::Serialize;
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_message_bytes: usize,
    pub max_records: usize,
    pub max_pointer_jumps: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_message_bytes: 65_535,
            max_records: 4096,
            max_pointer_jumps: 128,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Question {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum RData {
    A(String),
    Aaaa(String),
    Name(String),
    Text(Vec<String>),
    Raw(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Record {
    pub name: String,
    pub rr_type: u16,
    pub class: u16,
    pub ttl: u32,
    pub data: RData,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub section: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Message {
    pub id: u16,
    pub response: bool,
    pub rcode: u8,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authorities: Vec<Record>,
    pub additionals: Vec<Record>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Incomplete,
    Invalid(String),
    Limit(String),
}

fn u16at(b: &[u8], p: usize) -> Result<u16, DecodeError> {
    let v = b.get(p..p + 2).ok_or(DecodeError::Incomplete)?;
    Ok(u16::from_be_bytes([v[0], v[1]]))
}
fn u32at(b: &[u8], p: usize) -> Result<u32, DecodeError> {
    let v = b.get(p..p + 4).ok_or(DecodeError::Incomplete)?;
    Ok(u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
}

fn name_at(packet: &[u8], start: usize, max_jumps: usize) -> Result<(String, usize), DecodeError> {
    let mut labels: Vec<String> = Vec::new();
    let mut pos = start;
    let mut consumed = None;
    let mut jumps = 0usize;
    let mut visited = vec![false; packet.len()];
    let mut wire_len = 1usize;
    loop {
        let byte = *packet.get(pos).ok_or(DecodeError::Incomplete)?;
        if byte & 0xc0 == 0xc0 {
            let second = *packet.get(pos + 1).ok_or(DecodeError::Incomplete)?;
            let target = (((byte as usize) & 0x3f) << 8) | second as usize;
            consumed.get_or_insert(pos + 2);
            if target >= packet.len() {
                return Err(DecodeError::Invalid(
                    "compression pointer out of range".into(),
                ));
            }
            jumps += 1;
            if jumps > max_jumps {
                return Err(DecodeError::Limit(
                    "compression pointer traversal limit exceeded".into(),
                ));
            }
            if visited[target] {
                return Err(DecodeError::Invalid("compression pointer loop".into()));
            }
            visited[target] = true;
            pos = target;
            continue;
        }
        if byte & 0xc0 != 0 {
            return Err(DecodeError::Invalid("reserved DNS label encoding".into()));
        }
        pos += 1;
        if byte == 0 {
            return Ok((
                if labels.is_empty() {
                    ".".into()
                } else {
                    labels.join(".")
                },
                consumed.unwrap_or(pos),
            ));
        }
        let len = byte as usize;
        wire_len = wire_len
            .checked_add(len + 1)
            .ok_or_else(|| DecodeError::Invalid("name length overflow".into()))?;
        if wire_len > 255 {
            return Err(DecodeError::Invalid("DNS name exceeds 255 bytes".into()));
        }
        let label = packet.get(pos..pos + len).ok_or(DecodeError::Incomplete)?;
        if !label.is_ascii() {
            return Err(DecodeError::Invalid("non-ASCII label".into()));
        }
        labels.push(String::from_utf8_lossy(label).to_ascii_lowercase());
        pos += len;
    }
}

fn record(packet: &[u8], pos: usize, limits: Limits) -> Result<(Record, usize), DecodeError> {
    let (name, mut p) = name_at(packet, pos, limits.max_pointer_jumps)?;
    let rr_type = u16at(packet, p)?;
    let class = u16at(packet, p + 2)?;
    let ttl = u32at(packet, p + 4)?;
    let rdlen = u16at(packet, p + 8)? as usize;
    p += 10;
    let end = p
        .checked_add(rdlen)
        .ok_or_else(|| DecodeError::Invalid("RDATA length overflow".into()))?;
    let data = packet.get(p..end).ok_or(DecodeError::Incomplete)?;
    let parsed = match rr_type {
        1 if rdlen == 4 => RData::A(Ipv4Addr::new(data[0], data[1], data[2], data[3]).to_string()),
        28 if rdlen == 16 => {
            let mut a = [0u8; 16];
            a.copy_from_slice(data);
            RData::Aaaa(Ipv6Addr::from(a).to_string())
        }
        2 | 5 | 12 => match name_at(packet, p, limits.max_pointer_jumps) {
            Ok((n, after)) if after <= end => RData::Name(n),
            _ => RData::Raw(data.to_vec()),
        },
        16 => {
            let mut strings = Vec::new();
            let mut i = 0;
            let mut valid = true;
            while i < rdlen {
                let n = data[i] as usize;
                i += 1;
                if i + n > rdlen {
                    valid = false;
                    break;
                }
                strings.push(String::from_utf8_lossy(&data[i..i + n]).into_owned());
                i += n;
            }
            if valid {
                RData::Text(strings)
            } else {
                RData::Raw(data.to_vec())
            }
        }
        _ => RData::Raw(data.to_vec()),
    };
    Ok((
        Record {
            name,
            rr_type,
            class,
            ttl,
            data: parsed,
        },
        end,
    ))
}

fn decode_inner(
    packet: &[u8],
    limits: Limits,
    allow_truncated: bool,
) -> Result<Message, DecodeError> {
    if packet.len() > limits.max_message_bytes {
        return Err(DecodeError::Limit("DNS message exceeds byte limit".into()));
    }
    if packet.len() < 12 {
        return Err(DecodeError::Incomplete);
    }
    let flags = u16at(packet, 2)?;
    let counts = [
        u16at(packet, 4)? as usize,
        u16at(packet, 6)? as usize,
        u16at(packet, 8)? as usize,
        u16at(packet, 10)? as usize,
    ];
    let total: usize = counts.iter().sum();
    if total > limits.max_records {
        return Err(DecodeError::Limit("record count limit exceeded".into()));
    }
    let mut msg = Message {
        id: u16at(packet, 0)?,
        response: flags & 0x8000 != 0,
        rcode: (flags & 15) as u8,
        questions: Vec::new(),
        answers: Vec::new(),
        authorities: Vec::new(),
        additionals: Vec::new(),
        diagnostics: Vec::new(),
    };
    let mut p = 12;
    for _ in 0..counts[0] {
        let (name, next) = name_at(packet, p, limits.max_pointer_jumps)?;
        p = next;
        let qtype = u16at(packet, p)?;
        let qclass = u16at(packet, p + 2)?;
        p += 4;
        msg.questions.push(Question {
            name,
            qtype,
            qclass,
        });
    }
    let sections: [&mut Vec<Record>; 3] =
        [&mut msg.answers, &mut msg.authorities, &mut msg.additionals];
    for (idx, count) in counts[1..].iter().enumerate() {
        for _ in 0..*count {
            match record(packet, p, limits) {
                Ok((r, next)) => {
                    sections[idx].push(r);
                    p = next;
                }
                Err(DecodeError::Incomplete) if allow_truncated => {
                    msg.diagnostics.push(Diagnostic {
                        section: ["answer", "authority", "additional"][idx].into(),
                        message: "truncated record section".into(),
                    });
                    return Ok(msg);
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(msg)
}

pub fn decode(packet: &[u8], limits: Limits) -> Result<Message, DecodeError> {
    decode_inner(packet, limits, true)
}

pub struct Decoder {
    buffer: Vec<u8>,
    limits: Limits,
}
impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            buffer: Vec::new(),
            limits,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Message>, DecodeError> {
        if self.buffer.len().saturating_add(bytes.len()) > self.limits.max_message_bytes {
            return Err(DecodeError::Limit(
                "buffer exceeds message byte limit".into(),
            ));
        }
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() < 12 {
            return Ok(Vec::new());
        }
        match decode_inner(&self.buffer, self.limits, false) {
            Ok(m) => {
                self.buffer.clear();
                Ok(vec![m])
            }
            Err(DecodeError::Incomplete) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Incomplete)
        }
    }
    pub fn finish_truncated(&mut self) -> Result<Option<Message>, DecodeError> {
        if self.buffer.is_empty() {
            return Ok(None);
        }
        let message = decode_inner(&self.buffer, self.limits, true)?;
        self.buffer.clear();
        Ok(Some(message))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct CacheKey {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
}
impl CacheKey {
    pub fn new(name: &str, qtype: u16, qclass: u16) -> Self {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        Self {
            name: if name.is_empty() { ".".into() } else { name },
            qtype,
            qclass,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheEntry {
    pub records: Vec<Record>,
    pub negative: bool,
    pub expires_at: u64,
}
#[derive(Default)]
pub struct TtlCache {
    entries: HashMap<CacheKey, CacheEntry>,
}
impl TtlCache {
    pub fn insert(
        &mut self,
        key: CacheKey,
        records: Vec<Record>,
        negative: bool,
        now: u64,
        negative_ttl: u32,
    ) -> bool {
        let ttl = if negative {
            negative_ttl
        } else {
            records.iter().map(|r| r.ttl).min().unwrap_or(0)
        };
        if ttl == 0 {
            self.entries.remove(&key);
            return false;
        }
        self.entries.insert(
            key,
            CacheEntry {
                records,
                negative,
                expires_at: now.saturating_add(ttl as u64),
            },
        );
        true
    }
    pub fn lookup(&mut self, key: &CacheKey, now: u64) -> Option<&CacheEntry> {
        if self.entries.get(key).is_some_and(|e| now >= e.expires_at) {
            self.entries.remove(key);
        }
        self.entries.get(key)
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn limits() -> Limits {
        Limits::default()
    }
    #[test]
    fn compressed_answer_and_pointer_loop() {
        let good = [
            0x12, 0x34, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0, 7, b'e', b'x', b'a', b'm', b'p', b'l',
            b'e', 0, 0, 1, 0, 1, 0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4, 1, 2, 3, 4,
        ];
        let m = decode(&good, limits()).unwrap();
        assert_eq!(m.answers[0].data, RData::A("1.2.3.4".into()));
        let loop_packet = [
            0, 1, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0x0c, 0, 1, 0, 1,
        ];
        assert!(matches!(
            decode(&loop_packet, limits()),
            Err(DecodeError::Invalid(_))
        ));
    }
    #[test]
    fn truncated_section_is_diagnostic_and_incremental_is_safe() {
        let packet = [0, 1, 0x80, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        let m = decode(&packet, limits()).unwrap();
        assert_eq!(m.diagnostics.len(), 1);
        let mut d = Decoder::new(limits());
        assert!(d.feed(&packet[..5]).unwrap().is_empty());
        assert!(d.feed(&packet[5..]).unwrap().is_empty());
        assert!(d.finish().is_err());
        assert_eq!(d.finish_truncated().unwrap().unwrap().diagnostics.len(), 1);
    }
    #[test]
    fn ttl_boundary_and_replay() {
        let mut c = TtlCache::default();
        let k = CacheKey::new("ExAmPle.COM.", 1, 1);
        let rr = Record {
            name: "example.com".into(),
            rr_type: 1,
            class: 1,
            ttl: 3,
            data: RData::A("1.2.3.4".into()),
        };
        assert!(c.insert(k.clone(), vec![rr], false, 100, 0));
        assert!(c.lookup(&k, 102).is_some());
        assert!(c.lookup(&k, 103).is_none());
        assert!(c.insert(k.clone(), vec![], true, 200, 5));
        assert!(c.lookup(&k, 204).unwrap().negative);
        assert!(c.lookup(&k, 205).is_none());
    }
}
