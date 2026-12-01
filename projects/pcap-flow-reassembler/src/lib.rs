use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(&'static str),
    Limit(&'static str),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid(s) | Self::Limit(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_capture_bytes: u64,
    pub max_record_bytes: u32,
    pub max_records: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_capture_bytes: 256 * 1024 * 1024,
            max_record_bytes: 16 * 1024 * 1024,
            max_records: 2_000_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Record {
    pub timestamp: u64,
    pub original_len: u32,
    pub data: Vec<u8>,
}
pub struct PcapReader<R> {
    reader: R,
    little: bool,
    nanos: bool,
    pub link_type: u32,
    limits: Limits,
    consumed: u64,
    records: u64,
}
impl<R: Read> PcapReader<R> {
    pub fn new(mut reader: R, limits: Limits) -> Result<Self, Error> {
        let mut h = [0; 24];
        reader.read_exact(&mut h)?;
        let (little, nanos) = match &h[..4] {
            [0xd4, 0xc3, 0xb2, 0xa1] => (true, false),
            [0xa1, 0xb2, 0xc3, 0xd4] => (false, false),
            [0x4d, 0x3c, 0xb2, 0xa1] => (true, true),
            [0xa1, 0xb2, 0x3c, 0x4d] => (false, true),
            _ => return Err(Error::Invalid("unsupported PCAP magic")),
        };
        let u16at = |n| {
            if little {
                u16::from_le_bytes([h[n], h[n + 1]])
            } else {
                u16::from_be_bytes([h[n], h[n + 1]])
            }
        };
        let u32at = |n| {
            if little {
                u32::from_le_bytes(h[n..n + 4].try_into().unwrap())
            } else {
                u32::from_be_bytes(h[n..n + 4].try_into().unwrap())
            }
        };
        if u16at(4) != 2 || u16at(6) != 4 {
            return Err(Error::Invalid("unsupported PCAP version"));
        }
        Ok(Self {
            reader,
            little,
            nanos,
            link_type: u32at(20),
            limits,
            consumed: 24,
            records: 0,
        })
    }
    pub fn next_record(&mut self) -> Result<Option<Record>, Error> {
        let mut h = [0; 16];
        let mut got = 0;
        while got < 16 {
            let n = self.reader.read(&mut h[got..])?;
            if n == 0 {
                if got == 0 {
                    return Ok(None);
                }
                return Err(Error::Invalid("truncated PCAP record header"));
            }
            got += n;
        }
        let word = |n| {
            if self.little {
                u32::from_le_bytes(h[n..n + 4].try_into().unwrap())
            } else {
                u32::from_be_bytes(h[n..n + 4].try_into().unwrap())
            }
        };
        let (sec, frac, cap, orig) = (word(0), word(4), word(8), word(12));
        if cap > orig {
            return Err(Error::Invalid("captured length exceeds original length"));
        }
        if cap > self.limits.max_record_bytes {
            return Err(Error::Limit("record exceeds configured limit"));
        }
        if self.records >= self.limits.max_records {
            return Err(Error::Limit("record count exceeds configured limit"));
        }
        if self
            .consumed
            .checked_add(16 + cap as u64)
            .filter(|n| *n <= self.limits.max_capture_bytes)
            .is_none()
        {
            return Err(Error::Limit("capture exceeds configured byte limit"));
        }
        let mut data = vec![0; cap as usize];
        self.reader.read_exact(&mut data)?;
        self.consumed += 16 + cap as u64;
        self.records += 1;
        let unit = if self.nanos { 1 } else { 1000 };
        Ok(Some(Record {
            timestamp: (sec as u64) * 1_000_000 + ((frac / unit) as u64),
            original_len: orig,
            data,
        }))
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize)]
pub struct Endpoint {
    pub address: String,
    pub port: u16,
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct FlowKey {
    pub source: Endpoint,
    pub destination: Endpoint,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Gap {
        start: u64,
        end: u64,
    },
    Overlap {
        start: u64,
        end: u64,
        policy: &'static str,
    },
    Retransmission {
        start: u64,
        end: u64,
    },
    OutOfOrder {
        start: u64,
    },
    Truncated {
        retained: usize,
    },
    Evicted {
        reason: &'static str,
    },
}
#[derive(Clone, Debug, Serialize)]
pub struct Stream {
    pub source: Endpoint,
    pub destination: Endpoint,
    pub start_sequence: u64,
    pub bytes: Vec<u8>,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug)]
struct Direction {
    origin: u64,
    data: BTreeMap<u64, u8>,
    seen_end: u64,
    events: Vec<Event>,
    retained: usize,
}
impl Direction {
    fn insert(&mut self, start: u64, payload: &[u8]) {
        if start < self.seen_end {
            self.events.push(Event::OutOfOrder { start });
        }
        let end = start.saturating_add(payload.len() as u64);
        let mut overlap_start = None;
        let mut overlap_end = 0;
        let mut duplicate = true;
        for (i, b) in payload.iter().enumerate() {
            let p = start + i as u64;
            if let Some(existing) = self.data.get(&p) {
                overlap_start.get_or_insert(p);
                overlap_end = p + 1;
                if existing != b {
                    duplicate = false;
                }
            } else {
                self.data.insert(p, *b);
                self.retained += 1;
                duplicate = false;
            }
        }
        if let Some(a) = overlap_start {
            if duplicate {
                self.events.push(Event::Retransmission {
                    start: a,
                    end: overlap_end,
                });
            } else {
                self.events.push(Event::Overlap {
                    start: a,
                    end: overlap_end,
                    policy: "first_seen",
                });
            }
        }
        self.seen_end = self.seen_end.max(end);
    }
    fn finish(self, src: Endpoint, dst: Endpoint) -> Stream {
        let mut bytes = Vec::new();
        let mut events = self.events;
        if !self.data.is_empty() {
            let mut expected = self.origin;
            for (&p, &b) in &self.data {
                if p > expected {
                    events.push(Event::Gap {
                        start: expected,
                        end: p,
                    });
                    expected = p;
                }
                bytes.push(b);
                expected = expected.max(p + 1);
            }
        }
        Stream {
            source: src,
            destination: dst,
            start_sequence: self.origin,
            bytes,
            events,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReassemblyLimits {
    pub max_flows: usize,
    pub max_bytes_per_flow: usize,
    pub max_total_bytes: usize,
}
impl Default for ReassemblyLimits {
    fn default() -> Self {
        Self {
            max_flows: 4096,
            max_bytes_per_flow: 4 * 1024 * 1024,
            max_total_bytes: 64 * 1024 * 1024,
        }
    }
}
#[derive(Default)]
struct Flow {
    dirs: HashMap<(Endpoint, Endpoint), Direction>,
    touched: u64,
}
pub struct Reassembler {
    limits: ReassemblyLimits,
    flows: HashMap<FlowKey, Flow>,
    total: usize,
    clock: u64,
}
impl Reassembler {
    pub fn new(limits: ReassemblyLimits) -> Self {
        Self {
            limits,
            flows: HashMap::new(),
            total: 0,
            clock: 0,
        }
    }
    pub fn ingest(
        &mut self,
        src: Endpoint,
        dst: Endpoint,
        seq: u32,
        syn: bool,
        payload: &[u8],
    ) -> Vec<Event> {
        self.clock += 1;
        let key = if (src.address.as_str(), src.port) < (dst.address.as_str(), dst.port) {
            FlowKey {
                source: src.clone(),
                destination: dst.clone(),
            }
        } else {
            FlowKey {
                source: dst.clone(),
                destination: src.clone(),
            }
        };
        if !self.flows.contains_key(&key) && self.flows.len() >= self.limits.max_flows {
            if let Some(old) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.touched)
                .map(|(k, _)| k.clone())
            {
                let f = self.flows.remove(&old).unwrap();
                self.total = self
                    .total
                    .saturating_sub(f.dirs.values().map(|d| d.retained).sum::<usize>());
            }
        }
        let flow = self.flows.entry(key).or_default();
        flow.touched = self.clock;
        let pair = (src.clone(), dst.clone());
        let sequence = (seq as u64) + u64::from(syn);
        let dir = flow.dirs.entry(pair).or_insert_with(|| Direction {
            origin: sequence,
            data: BTreeMap::new(),
            seen_end: sequence,
            events: Vec::new(),
            retained: 0,
        });
        if !payload.is_empty() {
            let before = dir.retained;
            dir.insert(sequence, payload);
            let added = dir.retained - before;
            self.total += added;
        }
        let mut ev = Vec::new();
        while dir.retained > self.limits.max_bytes_per_flow
            || self.total > self.limits.max_total_bytes
        {
            if let Some((&p, _)) = dir.data.iter().next() {
                dir.data.remove(&p);
                dir.retained -= 1;
                self.total -= 1;
                ev.push(Event::Truncated {
                    retained: dir.retained,
                });
            } else {
                break;
            }
        }
        ev
    }
    pub fn finish(self) -> Vec<Stream> {
        let mut out = Vec::new();
        for (_, flow) in self.flows {
            for ((src, dst), dir) in flow.dirs {
                out.push(dir.finish(src, dst));
            }
        }
        out.sort_by(|a, b| {
            (
                &a.source.address,
                a.source.port,
                &a.destination.address,
                a.destination.port,
            )
                .cmp(&(
                    &b.source.address,
                    b.source.port,
                    &b.destination.address,
                    b.destination.port,
                ))
        });
        out
    }
    pub fn retained_bytes(&self) -> usize {
        self.total
    }
}

#[derive(Clone, Debug)]
pub struct TcpSegment {
    pub source: Endpoint,
    pub destination: Endpoint,
    pub sequence: u32,
    pub syn: bool,
    pub payload: Vec<u8>,
}
pub fn decode_packet(link: u32, p: &[u8]) -> Result<Option<TcpSegment>, Error> {
    let (off, mut ethertype) = match link {
        1 => {
            if p.len() < 14 {
                return Ok(None);
            };
            (14, u16::from_be_bytes([p[12], p[13]]))
        }
        101 => {
            if p.is_empty() {
                return Ok(None);
            };
            (0, if p[0] >> 4 == 4 { 0x0800 } else { 0x86dd })
        }
        113 => {
            if p.len() < 16 {
                return Ok(None);
            };
            (16, u16::from_be_bytes([p[14], p[15]]))
        }
        _ => {
            return Err(Error::Invalid(
                "unsupported link type (supported: Ethernet, raw IP, Linux cooked v1)",
            ))
        }
    };
    let mut pos = off;
    if link != 101 {
        while ethertype == 0x8100 || ethertype == 0x88a8 {
            if p.len() < pos + 4 {
                return Ok(None);
            }
            ethertype = u16::from_be_bytes([p[pos + 2], p[pos + 3]]);
            pos += 4;
        }
    }
    if ethertype == 0x0800 {
        if p.len() < pos + 20 || p[pos] >> 4 != 4 {
            return Ok(None);
        }
        let ihl = (p[pos] & 15) as usize * 4;
        if ihl < 20
            || p.len() < pos + ihl
            || p[pos + 9] != 6
            || u16::from_be_bytes([p[pos + 6], p[pos + 7]]) & 0x1fff != 0
        {
            return Ok(None);
        }
        let total = u16::from_be_bytes([p[pos + 2], p[pos + 3]]) as usize;
        if total < ihl + 20 {
            return Ok(None);
        }
        let a =
            std::net::Ipv4Addr::new(p[pos + 12], p[pos + 13], p[pos + 14], p[pos + 15]).to_string();
        let b =
            std::net::Ipv4Addr::new(p[pos + 16], p[pos + 17], p[pos + 18], p[pos + 19]).to_string();
        let tcp = pos + ihl;
        if p.len() < tcp + 20 {
            return Ok(None);
        }
        let h = (p[tcp + 12] >> 4) as usize * 4;
        if h < 20 || total < ihl + h {
            return Ok(None);
        }
        let seq = u32::from_be_bytes(p[tcp + 4..tcp + 8].try_into().unwrap());
        let flags = p[tcp + 13];
        let n = total - ihl - h;
        if p.len() < tcp + h + n {
            return Ok(None);
        }
        Ok(Some(TcpSegment {
            source: Endpoint {
                address: a,
                port: u16::from_be_bytes([p[tcp], p[tcp + 1]]),
            },
            destination: Endpoint {
                address: b,
                port: u16::from_be_bytes([p[tcp + 2], p[tcp + 3]]),
            },
            sequence: seq,
            syn: flags & 2 != 0,
            payload: p[tcp + h..tcp + h + n].to_vec(),
        }))
    } else {
        Ok(None)
    }
}

pub fn read_all<R: Read>(r: R, limits: Limits) -> Result<(u32, Vec<Record>), Error> {
    let mut p = PcapReader::new(r, limits)?;
    let link = p.link_type;
    let mut records = Vec::new();
    while let Some(r) = p.next_record()? {
        records.push(r)
    }
    Ok((link, records))
}

#[cfg(test)]
mod tests;
