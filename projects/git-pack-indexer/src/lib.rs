//! Bounded, offline parsing and resolution for Git packfiles and v2 indexes.
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
    path::Path,
};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub input_bytes: usize,
    pub objects: usize,
    pub object_bytes: usize,
    pub delta_depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 512 * 1024 * 1024,
            objects: 2_000_000,
            object_bytes: 64 * 1024 * 1024,
            delta_depth: 64,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub offset: usize,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackSummary {
    pub version: u32,
    pub object_count: u32,
    pub bytes: usize,
    pub pack_checksum: String,
    pub entries: Vec<PackEntry>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackEntry {
    pub offset: usize,
    pub kind: String,
    pub declared_size: u64,
    pub compressed_bytes: usize,
    pub base_offset: Option<usize>,
    pub base_id: Option<String>,
    pub id: Option<String>,
    pub resolved: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexSummary {
    pub version: u32,
    pub object_count: usize,
    pub pack_checksum: String,
    pub index_checksum: String,
    pub ids_sorted: bool,
    pub entry_offsets: Vec<u64>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Error)]
pub enum InspectError {
    #[error("input exceeds configured byte limit")]
    InputLimit,
    #[error("invalid input at byte {offset}: {message}")]
    Invalid { offset: usize, message: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
fn invalid(offset: usize, message: impl Into<String>) -> InspectError {
    InspectError::Invalid {
        offset,
        message: message.into(),
    }
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn sha1(b: &[u8]) -> [u8; 20] {
    Sha1::digest(b).into()
}
fn check_size(b: &[u8], l: &Limits) -> Result<(), InspectError> {
    if b.len() > l.input_bytes {
        Err(InspectError::InputLimit)
    } else {
        Ok(())
    }
}
fn object_id(kind: u8, data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(match kind {
        1 => b"commit ".as_slice(),
        2 => b"tree ",
        3 => b"blob ",
        4 => b"tag ",
        _ => b"blob ",
    });
    h.update(data.len().to_string().as_bytes());
    h.update([0]);
    h.update(data);
    h.finalize().into()
}
#[derive(Clone)]
struct Raw {
    offset: usize,
    kind: u8,
    declared: u64,
    data: Vec<u8>,
    compressed_bytes: usize,
    base_offset: Option<usize>,
    base_id: Option<[u8; 20]>,
}
fn parse_pack(bytes: &[u8], limits: &Limits) -> Result<(u32, Vec<Raw>, [u8; 20]), InspectError> {
    check_size(bytes, limits)?;
    if bytes.len() < 32 {
        return Err(invalid(0, "truncated pack header or trailer"));
    }
    if &bytes[..4] != b"PACK" {
        return Err(invalid(0, "bad pack signature"));
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 && version != 3 {
        return Err(invalid(4, format!("unsupported pack version {version}")));
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    if count as usize > limits.objects {
        return Err(InspectError::InputLimit);
    }
    let end = bytes.len() - 20;
    let sum = sha1(&bytes[..end]);
    if bytes[end..] != sum {
        return Err(invalid(end, "pack checksum mismatch"));
    }
    let mut pos = 12;
    let mut raw = Vec::with_capacity((count as usize).min(100_000));
    for _ in 0..count {
        let start = pos;
        if pos >= end {
            return Err(invalid(pos, "missing object entry"));
        }
        let first = bytes[pos];
        pos += 1;
        let kind = (first >> 4) & 7;
        let mut size = (first & 15) as u64;
        let mut shift = 4u32;
        let mut b = first;
        while b & 128 != 0 {
            if pos >= end || shift >= 64 {
                return Err(invalid(pos, "truncated or overflowing object size"));
            }
            b = bytes[pos];
            pos += 1;
            size |= ((b & 127) as u64)
                .checked_shl(shift)
                .ok_or_else(|| invalid(pos - 1, "object size overflow"))?;
            shift += 7;
        }
        if size > limits.object_bytes as u64 {
            return Err(InspectError::InputLimit);
        }
        let mut bo = None;
        let mut bi = None;
        match kind {
            1..=4 => {}
            6 => {
                if pos >= end {
                    return Err(invalid(pos, "truncated ofs-delta base"));
                }
                let mut x = bytes[pos];
                pos += 1;
                let mut d = (x & 127) as usize;
                while x & 128 != 0 {
                    if pos >= end || d > (usize::MAX >> 7) - 1 {
                        return Err(invalid(pos, "invalid ofs-delta distance"));
                    }
                    x = bytes[pos];
                    pos += 1;
                    d = ((d + 1) << 7) | (x & 127) as usize;
                }
                if d == 0 || d > start {
                    return Err(invalid(start, "ofs-delta base precedes pack data"));
                }
                bo = Some(start - d)
            }
            7 => {
                if pos + 20 > end {
                    return Err(invalid(pos, "truncated ref-delta object id"));
                }
                bi = Some(bytes[pos..pos + 20].try_into().unwrap());
                pos += 20
            }
            _ => return Err(invalid(start, format!("reserved object type {kind}"))),
        }
        let cs = pos;
        let mut dec = ZlibDecoder::new(Cursor::new(&bytes[cs..end]));
        let mut data = Vec::with_capacity((size as usize).min(65536));
        dec.by_ref()
            .take(limits.object_bytes.saturating_add(1) as u64)
            .read_to_end(&mut data)?;
        let consumed = dec.total_in() as usize;
        if data.len() > limits.object_bytes {
            return Err(InspectError::InputLimit);
        }
        if data.len() as u64 != size {
            return Err(invalid(
                start,
                format!(
                    "declared size {size} differs from inflated size {}",
                    data.len()
                ),
            ));
        }
        if consumed == 0 {
            return Err(invalid(cs, "invalid or truncated zlib stream"));
        }
        pos = cs
            .checked_add(consumed)
            .ok_or_else(|| invalid(cs, "compressed length overflow"))?;
        if pos > end {
            return Err(invalid(cs, "zlib stream crosses pack trailer"));
        }
        raw.push(Raw {
            offset: start,
            kind,
            declared: size,
            data,
            compressed_bytes: consumed,
            base_offset: bo,
            base_id: bi,
        });
    }
    if pos != end {
        return Err(invalid(
            pos,
            format!("{} unclaimed bytes before pack trailer", end - pos),
        ));
    }
    Ok((version, raw, sum))
}
fn read_var(data: &[u8], p: &mut usize) -> Result<usize, ()> {
    let mut n = 0usize;
    let mut s = 0;
    loop {
        let b = *data.get(*p).ok_or(())?;
        *p += 1;
        let v = ((b & 127) as usize).checked_shl(s).ok_or(())?;
        n = n.checked_add(v).ok_or(())?;
        if b & 128 == 0 {
            return Ok(n);
        }
        s += 7;
        if s >= usize::BITS {
            return Err(());
        }
    }
}
fn apply_delta(base: &[u8], delta: &[u8], limit: usize) -> Result<Vec<u8>, &'static str> {
    let mut p = 0;
    let base_len = read_var(delta, &mut p).map_err(|_| "invalid delta base size")?;
    let out_len = read_var(delta, &mut p).map_err(|_| "invalid delta result size")?;
    if base_len != base.len() {
        return Err("delta base size mismatch");
    }
    if out_len > limit {
        return Err("delta result exceeds object limit");
    }
    let mut out = Vec::with_capacity(out_len.min(65536));
    while p < delta.len() {
        let op = delta[p];
        p += 1;
        if op & 128 != 0 {
            let mut off = 0usize;
            let mut len = 0usize;
            for i in 0..4 {
                if op & (1 << i) != 0 {
                    off |= (*delta.get(p).ok_or("truncated delta copy")? as usize) << (8 * i);
                    p += 1
                }
            }
            for i in 0..3 {
                if op & (1 << (4 + i)) != 0 {
                    len |= (*delta.get(p).ok_or("truncated delta copy")? as usize) << (8 * i);
                    p += 1
                }
            }
            if len == 0 {
                len = 0x10000
            }
            let stop = off.checked_add(len).ok_or("delta copy overflow")?;
            if stop > base.len()
                || out.len().checked_add(len).ok_or("delta result overflow")? > out_len
            {
                return Err("delta copy out of bounds");
            }
            out.extend_from_slice(&base[off..stop]);
        } else if op != 0 {
            let n = op as usize;
            if p + n > delta.len()
                || out.len().checked_add(n).ok_or("delta result overflow")? > out_len
            {
                return Err("truncated or oversized delta insert");
            }
            out.extend_from_slice(&delta[p..p + n]);
            p += n
        } else {
            return Err("invalid zero delta opcode");
        }
    }
    if out.len() != out_len {
        return Err("delta result size mismatch");
    }
    Ok(out)
}
type Resolved = (u8, Vec<u8>, [u8; 20]);
fn resolve(raw: &[Raw], limits: &Limits) -> Result<Vec<Resolved>, InspectError> {
    let offsets: HashMap<usize, usize> =
        raw.iter().enumerate().map(|(i, r)| (r.offset, i)).collect();
    let ids: HashMap<[u8; 20], usize> = raw
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            if r.kind <= 4 {
                Some((object_id(r.kind, &r.data), i))
            } else {
                None
            }
        })
        .collect();
    let mut state = vec![0u8; raw.len()];
    let mut done: Vec<Option<Resolved>> = vec![None; raw.len()];
    #[allow(clippy::too_many_arguments)]
    fn one(
        i: usize,
        raw: &[Raw],
        offs: &HashMap<usize, usize>,
        ids: &HashMap<[u8; 20], usize>,
        state: &mut [u8],
        done: &mut [Option<Resolved>],
        depth: usize,
        l: &Limits,
    ) -> Result<Resolved, InspectError> {
        if depth > l.delta_depth {
            return Err(invalid(raw[i].offset, "delta chain depth limit exceeded"));
        }
        if state[i] == 1 {
            return Err(invalid(raw[i].offset, "delta cycle detected"));
        }
        if let Some(v) = &done[i] {
            return Ok(v.clone());
        }
        state[i] = 1;
        let r = &raw[i];
        let val = if r.kind <= 4 {
            (r.kind, r.data.clone(), object_id(r.kind, &r.data))
        } else {
            let base_idx = if let Some(o) = r.base_offset {
                *offs.get(&o).ok_or_else(|| {
                    invalid(r.offset, "ofs-delta references missing object offset")
                })?
            } else {
                let id = r.base_id.unwrap();
                *ids.get(&id).ok_or_else(|| {
                    invalid(r.offset, format!("ref-delta missing base {}", hex(&id)))
                })?
            };
            let (kind, base, _) = one(base_idx, raw, offs, ids, state, done, depth + 1, l)?;
            let data =
                apply_delta(&base, &r.data, l.object_bytes).map_err(|m| invalid(r.offset, m))?;
            (kind, data, [0; 20])
        };
        let id = object_id(val.0, &val.1);
        let actual = (val.0, val.1, id);
        state[i] = 2;
        done[i] = Some(actual.clone());
        Ok(actual)
    }
    let mut out = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        out.push(one(
            i, raw, &offsets, &ids, &mut state, &mut done, 0, limits,
        )?)
    }
    Ok(out)
}
pub fn inspect_pack(bytes: &[u8], limits: &Limits) -> Result<PackSummary, InspectError> {
    let (v, raw, sum) = parse_pack(bytes, limits)?;
    let resolved = resolve(&raw, limits)?;
    let entries = raw
        .iter()
        .zip(resolved)
        .map(|(r, (_, _, id))| PackEntry {
            offset: r.offset,
            kind: match r.kind {
                1 => "commit",
                2 => "tree",
                3 => "blob",
                4 => "tag",
                6 => "ofs-delta",
                _ => "ref-delta",
            }
            .into(),
            declared_size: r.declared,
            compressed_bytes: r.compressed_bytes,
            base_offset: r.base_offset,
            base_id: r.base_id.map(|x| hex(&x)),
            id: Some(hex(&id)),
            resolved: true,
        })
        .collect();
    Ok(PackSummary {
        version: v,
        object_count: raw.len() as u32,
        bytes: bytes.len(),
        pack_checksum: hex(&sum),
        entries,
        diagnostics: vec![],
    })
}
fn read_bounded(path: &Path, l: &Limits) -> Result<Vec<u8>, InspectError> {
    let f = std::fs::File::open(path)?;
    let mut b = Vec::with_capacity(l.input_bytes.min(65536));
    f.take(l.input_bytes.saturating_add(1) as u64)
        .read_to_end(&mut b)?;
    check_size(&b, l)?;
    Ok(b)
}
pub fn inspect_pack_path(path: &Path, l: &Limits) -> Result<PackSummary, InspectError> {
    inspect_pack(&read_bounded(path, l)?, l)
}
pub fn lookup_object(bytes: &[u8], id: &str, l: &Limits) -> Result<Option<Vec<u8>>, InspectError> {
    let (v, raw, _) = parse_pack(bytes, l)?;
    let vals = resolve(&raw, l)?;
    let _ = v;
    for (_, data, oid) in vals {
        if hex(&oid).eq_ignore_ascii_case(id) {
            return Ok(Some(data));
        }
    }
    Ok(None)
}
pub fn lookup_object_path(
    path: &Path,
    id: &str,
    l: &Limits,
) -> Result<Option<Vec<u8>>, InspectError> {
    lookup_object(&read_bounded(path, l)?, id, l)
}
pub fn inspect_index(bytes: &[u8], l: &Limits) -> Result<IndexSummary, InspectError> {
    check_size(bytes, l)?;
    if bytes.len() < 1072 {
        return Err(invalid(0, "truncated index"));
    }
    if bytes[..4] != [255, 116, 79, 99] {
        return Err(invalid(0, "unsupported index signature (expected v2)"));
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 {
        return Err(invalid(4, "only index version 2 is supported"));
    }
    let fan = &bytes[8..1032];
    let n = u32::from_be_bytes(fan[1020..1024].try_into().unwrap()) as usize;
    if n > l.objects {
        return Err(InspectError::InputLimit);
    }
    let ids0 = 1032usize;
    let crc = ids0
        .checked_add(
            n.checked_mul(20)
                .ok_or_else(|| invalid(ids0, "index table overflow"))?,
        )
        .ok_or_else(|| invalid(ids0, "index table overflow"))?;
    let off = crc
        .checked_add(n * 4)
        .ok_or_else(|| invalid(crc, "index table overflow"))?;
    let minimum = off
        .checked_add(n * 4 + 40)
        .ok_or_else(|| invalid(off, "index table overflow"))?;
    if bytes.len() < minimum || !(bytes.len() - minimum).is_multiple_of(8) {
        return Err(invalid(bytes.len(), "index table length mismatch"));
    }
    let large = (bytes.len() - minimum) / 8;
    let mut prev = 0;
    for i in 0..256 {
        let x = u32::from_be_bytes(fan[i * 4..i * 4 + 4].try_into().unwrap());
        if x < prev {
            return Err(invalid(8 + i * 4, "fanout table decreases"));
        }
        prev = x
    }
    if prev as usize != n {
        return Err(invalid(1028, "fanout count mismatch"));
    }
    let ids = &bytes[ids0..crc];
    let (id_chunks, _) = ids.as_chunks::<20>();
    if !id_chunks.windows(2).all(|w| w[0] < w[1]) {
        return Err(invalid(ids0, "object IDs are not strictly sorted"));
    }
    let mut hist = [0u32; 256];
    for x in id_chunks {
        hist[x[0] as usize] += 1
    }
    let mut total = 0;
    for (i, x) in hist.iter().enumerate() {
        total += x;
        if u32::from_be_bytes(fan[i * 4..i * 4 + 4].try_into().unwrap()) != total {
            return Err(invalid(8 + i * 4, "fanout disagrees with object IDs"));
        }
    }
    let mut refs = BTreeMap::new();
    let mut offsets = Vec::with_capacity(n.min(100000));
    let mut seen = std::collections::BTreeSet::new();
    for (i, x) in bytes[off..off + n * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let x = u32::from_be_bytes(*x);
        let o = if x & 0x80000000 != 0 {
            let idx = (x & 0x7fffffff) as usize;
            if idx >= large {
                return Err(invalid(off + i * 4, "large offset index out of range"));
            }
            refs.insert(idx, ());
            u64::from_be_bytes(
                bytes[off + n * 4 + idx * 8..off + n * 4 + idx * 8 + 8]
                    .try_into()
                    .unwrap(),
            )
        } else {
            u64::from(x)
        };
        if o < 12 || !seen.insert(o) {
            return Err(invalid(off + i * 4, "invalid or duplicate pack offset"));
        }
        offsets.push(o)
    }
    if refs.len() != large {
        return Err(invalid(off, "unreferenced large offset"));
    }
    let pp = bytes.len() - 40;
    let idxsum = sha1(&bytes[..bytes.len() - 20]);
    if bytes[bytes.len() - 20..] != idxsum {
        return Err(invalid(bytes.len() - 20, "index checksum mismatch"));
    }
    Ok(IndexSummary {
        version,
        object_count: n,
        pack_checksum: hex(&bytes[pp..pp + 20]),
        index_checksum: hex(&idxsum),
        ids_sorted: true,
        entry_offsets: offsets,
        diagnostics: vec![],
    })
}
pub fn inspect_index_path(path: &Path, l: &Limits) -> Result<IndexSummary, InspectError> {
    inspect_index(&read_bounded(path, l)?, l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;
    fn var(mut n: usize) -> Vec<u8> {
        let mut v = vec![(n & 127) as u8];
        n >>= 7;
        while n > 0 {
            let last = v.len() - 1;
            v[last] |= 128;
            v.push((n & 127) as u8);
            n >>= 7;
        }
        v
    }
    fn entry(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut v = vec![(kind << 4) | ((data.len().min(15)) as u8)];
        let mut n = data.len() >> 4;
        while n > 0 {
            let b = (n & 127) as u8;
            n >>= 7;
            v.push(if n > 0 { b | 128 } else { b })
        }
        let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        v.extend(e.finish().unwrap());
        v
    }
    fn pack(items: Vec<Vec<u8>>) -> Vec<u8> {
        let mut p = b"PACK\0\0\0\x02".to_vec();
        p.extend((items.len() as u32).to_be_bytes());
        for x in items {
            p.extend(x)
        }
        let s = sha1(&p);
        p.extend(s);
        p
    }
    #[test]
    fn resolves_delta_and_detects_limits() {
        let base = b"hello world";
        let mut d = var(base.len());
        d.extend(var(11));
        d.push(0x90);
        d.push(11);
        let first = entry(3, base);
        let distance = first.len();
        let mut delta_entry = vec![0x64, distance as u8];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&d).unwrap();
        delta_entry.extend(encoder.finish().unwrap());
        let p = pack(vec![first, delta_entry]);
        let s = inspect_pack(&p, &Limits::default()).unwrap();
        assert_eq!(s.entries.len(), 2);
        assert!(s.entries.iter().all(|e| e.resolved && e.id.is_some()));
        let id = s.entries[1].id.as_ref().unwrap();
        assert_eq!(
            lookup_object(&p, id, &Limits::default()).unwrap().unwrap(),
            base
        );
        let l = Limits {
            delta_depth: 0,
            ..Limits::default()
        };
        assert!(inspect_pack(&p, &l).is_err());
    }
    #[test]
    fn rejects_corruption_and_resource_limit() {
        let mut p = pack(vec![entry(3, b"abc")]);
        *p.last_mut().unwrap() ^= 1;
        assert!(inspect_pack(&p, &Limits::default())
            .unwrap_err()
            .to_string()
            .contains("checksum"));
        let p = pack(vec![entry(3, b"abc")]);
        let l = Limits {
            object_bytes: 2,
            ..Limits::default()
        };
        assert!(matches!(
            inspect_pack(&p, &l),
            Err(InspectError::InputLimit)
        ));
    }
}
