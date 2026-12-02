use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::{Ipv4Addr, Ipv6Addr};

const IDB: u32 = 1;
const EPB: u32 = 6;
const MAX_BLOCK_DEFAULT: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}
impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: u64,
    pub message: String,
}
#[derive(Clone, Debug, Default)]
pub struct Capture {
    pub interfaces: Vec<Interface>,
    pub flows: BTreeMap<FlowKey, Flow>,
    pub packets_seen: u64,
    pub packets_decoded: u64,
    pub diagnostics: Vec<Diagnostic>,
    pub truncated: bool,
    pub limit_reached: bool,
}
#[derive(Clone, Debug)]
pub struct Interface {
    pub link_type: u16,
    pub snap_len: u32,
    pub timestamp_resolution: f64,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Endpoint {
    pub address: String,
    pub port: u16,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FlowKey {
    pub protocol: u8,
    pub first: Endpoint,
    pub second: Endpoint,
}
#[derive(Clone, Debug, Default)]
pub struct Flow {
    pub packets: u64,
    pub bytes: u64,
    pub first_timestamp_ns: u64,
    pub last_timestamp_ns: u64,
    pub tcp_flags: u16,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_block_bytes: usize,
    pub max_packets: u64,
    pub max_flows: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_block_bytes: MAX_BLOCK_DEFAULT,
            max_packets: u64::MAX,
            max_flows: usize::MAX,
        }
    }
}

enum ReadBlock {
    Short,
    Data(Vec<u8>),
}
fn read_exact_class<R: Read>(r: &mut R, b: &mut [u8]) -> io::Result<bool> {
    let mut n = 0;
    while n < b.len() {
        match r.read(&mut b[n..])? {
            0 if n == 0 => return Ok(false),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated block",
                ))
            }
            k => n += k,
        }
    }
    Ok(true)
}
fn block<R: Read>(r: &mut R, prefix: [u8; 8], endian: Endian, max: usize) -> io::Result<ReadBlock> {
    let len = endian.u32(&prefix[4..8]) as usize;
    if len < 12 || !len.is_multiple_of(4) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid block length {len}"),
        ));
    }
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("block length {len} exceeds limit {max}"),
        ));
    }
    let mut v = vec![0; len];
    v[..8].copy_from_slice(&prefix);
    if !read_exact_class(r, &mut v[8..])? {
        return Ok(ReadBlock::Short);
    }
    if endian.u32(&v[len - 4..]) as usize != len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block length trailer mismatch",
        ));
    }
    Ok(ReadBlock::Data(v))
}
fn options_tsresol(options: &[u8], e: Endian) -> f64 {
    let mut p = 0;
    while p + 4 <= options.len() {
        let code = e.u16(&options[p..]);
        let len = e.u16(&options[p + 2..]) as usize;
        p += 4;
        if code == 0 {
            break;
        }
        if p + len > options.len() {
            break;
        }
        if code == 9 && len == 1 {
            let x = options[p];
            return if x & 0x80 == 0 {
                10f64.powi(-(x as i32))
            } else {
                2f64.powi(-((x & 0x7f) as i32))
            };
        }
        p += (len + 3) & !3;
    }
    1e-6
}
fn endpoint_cmp(a: &Endpoint, b: &Endpoint) -> std::cmp::Ordering {
    a.cmp(b)
}
fn packet(bytes: &[u8], link: u16) -> Result<(u8, Endpoint, Endpoint, u16), &'static str> {
    if link != 1 {
        return Err("unsupported link type");
    }
    if bytes.len() < 14 {
        return Err("short ethernet header");
    }
    let mut off = 14usize;
    let mut et = u16::from_be_bytes([bytes[12], bytes[13]]);
    while et == 0x8100 || et == 0x88a8 || et == 0x9100 {
        if bytes.len() < off + 4 {
            return Err("short vlan header");
        }
        et = u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]);
        off += 4;
    }
    let (proto, src, dst, transport) = match et {
        0x0800 => {
            if bytes.len() < off + 20 {
                return Err("short ipv4 header");
            }
            let ihl = ((bytes[off] & 15) as usize) * 4;
            if ihl < 20 || bytes.len() < off + ihl {
                return Err("invalid ipv4 header length");
            }
            let total = u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]) as usize;
            if total < ihl || bytes.len() < off + total {
                return Err("truncated ipv4 packet");
            }
            if u16::from_be_bytes([bytes[off + 6], bytes[off + 7]]) & 0x1fff != 0 {
                return Err("fragmented ipv4 packet");
            }
            let p = bytes[off + 9];
            let s = Ipv4Addr::new(
                bytes[off + 12],
                bytes[off + 13],
                bytes[off + 14],
                bytes[off + 15],
            )
            .to_string();
            let d = Ipv4Addr::new(
                bytes[off + 16],
                bytes[off + 17],
                bytes[off + 18],
                bytes[off + 19],
            )
            .to_string();
            (p, s, d, off + ihl)
        }
        0x86dd => {
            if bytes.len() < off + 40 {
                return Err("short ipv6 header");
            }
            let total = u16::from_be_bytes([bytes[off + 4], bytes[off + 5]]) as usize;
            if bytes.len() < off + 40 + total {
                return Err("truncated ipv6 packet");
            }
            let mut p = bytes[off + 6];
            let mut q = off + 40;
            let end = q + total;
            let s = Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[off + 8..off + 24]).unwrap())
                .to_string();
            let d = Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[off + 24..off + 40]).unwrap())
                .to_string();
            for _ in 0..8 {
                let n = match p {
                    0 | 43 | 60 => {
                        if q + 2 > end {
                            return Err("short ipv6 extension");
                        }
                        let n = (bytes[q + 1] as usize + 1) * 8;
                        Some(n)
                    }
                    44 => Some(8),
                    51 => {
                        if q + 2 > end {
                            return Err("short ipv6 extension");
                        }
                        Some((bytes[q + 1] as usize + 2) * 4)
                    }
                    _ => None,
                };
                if let Some(n) = n {
                    if q + n > end {
                        return Err("invalid ipv6 extension length");
                    }
                    p = bytes[q];
                    q += n;
                } else {
                    break;
                }
            }
            (p, s, d, q)
        }
        _ => return Err("unsupported ethernet protocol"),
    };
    if proto != 6 && proto != 17 {
        return Err("unsupported transport protocol");
    }
    let h = if proto == 6 { 20 } else { 8 };
    if bytes.len() < transport + h {
        return Err("short transport header");
    }
    let sp = u16::from_be_bytes([bytes[transport], bytes[transport + 1]]);
    let dp = u16::from_be_bytes([bytes[transport + 2], bytes[transport + 3]]);
    let flags = if proto == 6 {
        bytes[transport + 13] as u16
    } else {
        0
    };
    let mut a = Endpoint {
        address: src,
        port: sp,
    };
    let mut b = Endpoint {
        address: dst,
        port: dp,
    };
    if endpoint_cmp(&a, &b).is_gt() {
        std::mem::swap(&mut a, &mut b);
    }
    Ok((proto, a, b, flags))
}

pub fn read_capture<R: Read>(mut input: R, limits: Limits) -> io::Result<Capture> {
    let mut out = Capture::default();
    let mut offset = 0u64;
    let mut endian = None;
    loop {
        let mut first = [0; 8];
        let got = match read_exact_class(&mut input, &mut first) {
            Ok(v) => v,
            Err(_) => {
                out.truncated = true;
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "truncated block header".into(),
                });
                break;
            }
        };
        if !got {
            break;
        }
        let is_shb = first[..4] == [0x0a, 0x0d, 0x0d, 0x0a];
        if is_shb {
            let mut bom = [0; 4];
            let mut section_len = [0; 4];
            if input.read_exact(&mut bom).is_err() || input.read_exact(&mut section_len).is_err() {
                out.truncated = true;
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "truncated section header".into(),
                });
                break;
            }
            let e = match &bom {
                [0x4d, 0x3c, 0x2b, 0x1a] => Endian::Little,
                [0x1a, 0x2b, 0x3c, 0x4d] => Endian::Big,
                _ => {
                    out.diagnostics.push(Diagnostic {
                        offset,
                        message: "invalid byte-order magic".into(),
                    });
                    break;
                }
            };
            let len = e.u32(&section_len) as usize;
            if len < 28 || !len.is_multiple_of(4) {
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: format!("invalid section block length {len}"),
                });
                break;
            }
            if len > limits.max_block_bytes {
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: format!(
                        "block length {len} exceeds limit {}",
                        limits.max_block_bytes
                    ),
                });
                break;
            }
            let mut v = vec![0; len];
            v[..8].copy_from_slice(&first);
            v[8..12].copy_from_slice(&bom);
            v[12..16].copy_from_slice(&section_len);
            if len > 16 && input.read_exact(&mut v[16..]).is_err() {
                out.truncated = true;
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "truncated section block".into(),
                });
                break;
            }
            if e.u32(&v[len - 4..]) as usize != len {
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "block length trailer mismatch".into(),
                });
                break;
            }
            endian = Some(e);
            if e.u16(&v[16..18]) != 1 {
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "unsupported pcapng major version".into(),
                });
                break;
            }
            offset += v.len() as u64;
            continue;
        }
        let Some(e) = endian else {
            out.diagnostics.push(Diagnostic {
                offset,
                message: "expected section header".into(),
            });
            break;
        };
        match block(&mut input, first, e, limits.max_block_bytes) {
            Ok(ReadBlock::Data(v)) => {
                let _block_offset = offset;
                offset += v.len() as u64;
                let typ = e.u32(&v[..4]);
                let body = &v[8..v.len() - 4];
                if typ == IDB {
                    if body.len() < 8 {
                        out.diagnostics.push(Diagnostic {
                            offset,
                            message: "short interface block".into(),
                        });
                    } else {
                        out.interfaces.push(Interface {
                            link_type: e.u16(body),
                            snap_len: e.u32(&body[4..8]),
                            timestamp_resolution: options_tsresol(&body[8..], e),
                        });
                    }
                } else if typ == EPB {
                    out.packets_seen += 1;
                    if out.packets_seen > limits.max_packets {
                        out.limit_reached = true;
                        break;
                    }
                    if body.len() < 20 {
                        out.diagnostics.push(Diagnostic {
                            offset,
                            message: "short enhanced packet block".into(),
                        });
                    } else {
                        let iid = e.u32(body) as usize;
                        let cap = e.u32(&body[12..]) as usize;
                        let orig = e.u32(&body[16..]) as u64;
                        if iid >= out.interfaces.len() {
                            out.diagnostics.push(Diagnostic {
                                offset,
                                message: "packet references unknown interface".into(),
                            });
                        } else if cap as u64 > orig || cap > body.len().saturating_sub(20) {
                            out.diagnostics.push(Diagnostic {
                                offset,
                                message: "invalid captured packet length".into(),
                            });
                        } else {
                            let t = ((e.u32(&body[4..]) as u64) << 32) | e.u32(&body[8..]) as u64;
                            let iface = &out.interfaces[iid];
                            let timestamp = (t as f64 * iface.timestamp_resolution * 1e9) as u64;
                            match packet(&body[20..20 + cap], iface.link_type) {
                                Ok((proto, a, b, flags)) => {
                                    let key = FlowKey {
                                        protocol: proto,
                                        first: a,
                                        second: b,
                                    };
                                    if !out.flows.contains_key(&key)
                                        && out.flows.len() >= limits.max_flows
                                    {
                                        out.limit_reached = true;
                                        break;
                                    }
                                    let f = out.flows.entry(key).or_default();
                                    if f.packets == 0 {
                                        f.first_timestamp_ns = timestamp;
                                    }
                                    f.last_timestamp_ns = timestamp;
                                    f.packets += 1;
                                    f.bytes += orig;
                                    f.tcp_flags |= flags;
                                    out.packets_decoded += 1;
                                }
                                Err(msg) => out.diagnostics.push(Diagnostic {
                                    offset,
                                    message: msg.into(),
                                }),
                            }
                        }
                    }
                }
            }
            Ok(ReadBlock::Short) => {
                out.truncated = true;
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: "truncated block body".into(),
                });
                break;
            }
            Err(err) => {
                out.diagnostics.push(Diagnostic {
                    offset,
                    message: err.to_string(),
                });
                break;
            }
        }
    }
    Ok(out)
}

pub fn capture_json(c: &Capture) -> String {
    let mut s = String::new();
    s.push_str("{\"interfaces\":[");
    for (i, x) in c.interfaces.iter().enumerate() {
        if i > 0 {
            s.push(',')
        }
        s.push_str(&format!(
            "{{\"link_type\":{},\"snap_len\":{},\"timestamp_resolution\":{}}}",
            x.link_type, x.snap_len, x.timestamp_resolution
        ));
    }
    s.push_str("],\"packets_seen\":");
    s.push_str(&c.packets_seen.to_string());
    s.push_str(",\"packets_decoded\":");
    s.push_str(&c.packets_decoded.to_string());
    s.push_str(",\"truncated\":");
    s.push_str(if c.truncated { "true" } else { "false" });
    s.push_str(",\"limit_reached\":");
    s.push_str(if c.limit_reached { "true" } else { "false" });
    s.push_str(",\"diagnostics\":[");
    for (i, d) in c.diagnostics.iter().enumerate() {
        if i > 0 {
            s.push(',')
        }
        s.push_str(&format!(
            "{{\"offset\":{},\"message\":\"{}\"}}",
            d.offset,
            escape(&d.message)
        ));
    }
    s.push_str("],\"flows\":[");
    for (i, (k, f)) in c.flows.iter().enumerate() {
        if i > 0 {
            s.push(',')
        }
        s.push_str(&format!("{{\"protocol\":{},\"source\":\"{}:{}\",\"destination\":\"{}:{}\",\"packets\":{},\"bytes\":{},\"duration_ns\":{},\"tcp_flags\":{}}}",k.protocol,escape(&k.first.address),k.first.port,escape(&k.second.address),k.second.port,f.packets,f.bytes,f.last_timestamp_ns.saturating_sub(f.first_timestamp_ns),f.tcp_flags));
    }
    s.push_str("]}");
    s
}
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w16(v: u16, e: Endian) -> [u8; 2] {
        match e {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        }
    }
    fn w32(v: u32, e: Endian) -> [u8; 4] {
        match e {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        }
    }
    fn block(t: u32, b: Vec<u8>, e: Endian) -> Vec<u8> {
        let len = (12 + b.len() + 3) & !3;
        let mut v = Vec::new();
        v.extend(w32(t, e));
        v.extend(w32(len as u32, e));
        v.extend(b);
        v.resize(len - 4, 0);
        v.extend(w32(len as u32, e));
        v
    }
    fn section(e: Endian) -> Vec<u8> {
        let len = 28u32;
        let mut v = Vec::new();
        v.extend([0x0a, 0x0d, 0x0d, 0x0a]);
        v.extend(w32(len, e));
        v.extend(match e {
            Endian::Little => [0x4d, 0x3c, 0x2b, 0x1a],
            Endian::Big => [0x1a, 0x2b, 0x3c, 0x4d],
        });
        v.extend(w16(1, e));
        v.extend(w16(0, e));
        v.extend(w32(u32::MAX, e));
        v.extend(w32(len, e));
        v
    }
    fn frame(ipv6: bool) -> Vec<u8> {
        let mut b = vec![0; 14];
        b[12..14].copy_from_slice(&w16(if ipv6 { 0x86dd } else { 0x0800 }, Endian::Big));
        if ipv6 {
            b.resize(14 + 40 + 20, 0);
            b[14] = 0x60;
            b[18..20].copy_from_slice(&20u16.to_be_bytes());
            b[20] = 6;
            b[22..38].copy_from_slice(&Ipv6Addr::LOCALHOST.octets());
            b[38..54].copy_from_slice(&Ipv6Addr::LOCALHOST.octets());
            b[54..56].copy_from_slice(&1u16.to_be_bytes());
            b[56..58].copy_from_slice(&2u16.to_be_bytes());
            b[67] = 0x12;
        } else {
            b.resize(14 + 20 + 20, 0);
            b[14] = 0x45;
            b[16..18].copy_from_slice(&40u16.to_be_bytes());
            b[23] = 6;
            b[26..30].copy_from_slice(&[10, 0, 0, 1]);
            b[30..34].copy_from_slice(&[10, 0, 0, 2]);
            b[34..36].copy_from_slice(&1u16.to_be_bytes());
            b[36..38].copy_from_slice(&2u16.to_be_bytes());
            b[47] = 0x12;
        }
        b
    }
    fn capture(e: Endian) -> Vec<u8> {
        let mut v = section(e);
        for _ in 0..2 {
            let mut idb = Vec::new();
            idb.extend(w16(1, e));
            idb.extend(w16(0, e));
            idb.extend(w32(65535, e));
            v.extend(block(IDB, idb, e));
        }
        for (i, ip6) in [(0, false), (1, true)] {
            let f = frame(ip6);
            let mut p = Vec::new();
            p.extend(w32(i, e));
            p.extend(w32(0, e));
            p.extend(w32(1000, e));
            p.extend(w32(f.len() as u32, e));
            p.extend(w32(f.len() as u32, e));
            p.extend(&f);
            v.extend(block(EPB, p, e));
        }
        v
    }
    #[test]
    fn both_endians_interfaces_and_ip_versions() {
        for e in [Endian::Little, Endian::Big] {
            let c = read_capture(capture(e).as_slice(), Limits::default()).unwrap();
            assert_eq!(c.interfaces.len(), 2, "{:?}", c.diagnostics);
            assert_eq!(c.packets_decoded, 2, "{:?}", c.diagnostics);
            assert_eq!(c.flows.len(), 2);
        }
    }
    #[test]
    fn truncation_and_limits_are_explicit() {
        let mut v = capture(Endian::Little);
        v.truncate(v.len() - 3);
        let c = read_capture(v.as_slice(), Limits::default()).unwrap();
        assert!(c.truncated || !c.diagnostics.is_empty());
        let c = read_capture(
            capture(Endian::Little).as_slice(),
            Limits {
                max_packets: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(c.limit_reached);
    }
}
