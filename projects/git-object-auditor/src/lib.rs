use flate2::read::ZlibDecoder;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
};

const MAX_OBJECT: usize = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub offset: Option<u64>,
    pub oid: Option<String>,
}
#[derive(Debug, Clone)]
pub struct Entry {
    pub offset: u64,
    pub oid: [u8; 20],
    pub crc: u32,
}
#[derive(Debug)]
pub struct PackObject {
    pub offset: u64,
    pub kind: u8,
    pub data: Vec<u8>,
    pub base: Option<BaseRef>,
}
#[derive(Debug, Clone)]
pub enum BaseRef {
    Offset(u64),
    Oid([u8; 20]),
}
#[derive(Debug)]
pub struct Pack {
    pub objects: Vec<PackObject>,
    pub trailer: [u8; 20],
}
#[derive(Debug)]
pub enum ObjectKind {
    Commit,
    Tree,
    Blob,
    Tag,
    OffsetDelta(u64),
    RefDelta([u8; 20]),
}

fn diag(code: &'static str, msg: impl Into<String>, offset: Option<u64>) -> Diagnostic {
    Diagnostic {
        code,
        message: msg.into(),
        offset,
        oid: None,
    }
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn parse_index(data: &[u8]) -> Result<Vec<Entry>, Diagnostic> {
    if data.len() < 8 + 256 * 4 + 40 {
        return Err(diag(
            "INDEX_TRUNCATED",
            "index shorter than v2 minimum",
            None,
        ));
    }
    if &data[..4] != b"\xfftOc" {
        return Err(diag(
            "INDEX_SIGNATURE",
            "expected pack index v2 signature",
            Some(0),
        ));
    }
    if be32(&data[4..8]) != 2 {
        return Err(diag(
            "INDEX_VERSION",
            "only pack index v2 is supported",
            Some(4),
        ));
    }
    let fan = &data[8..8 + 256 * 4];
    let n = be32(&fan[252 * 4..256 * 4]) as usize;
    // The fanout table is cumulative and every bucket must be monotonic.
    let mut previous = 0;
    for i in 0..256 {
        let value = be32(&fan[i * 4..i * 4 + 4]) as usize;
        if value < previous || value > n {
            return Err(diag(
                "INDEX_FANOUT",
                "invalid cumulative fanout table",
                None,
            ));
        }
        previous = value;
    }
    let names_start = 8usize + 256 * 4;
    let names = names_start
        .checked_add(
            n.checked_mul(20)
                .ok_or_else(|| diag("INDEX_SIZE_OVERFLOW", "index table size overflow", None))?,
        )
        .ok_or_else(|| diag("INDEX_SIZE_OVERFLOW", "index table size overflow", None))?;
    let crcs = names;
    let offs = crcs
        .checked_add(n * 4)
        .ok_or_else(|| diag("INDEX_SIZE_OVERFLOW", "index table size overflow", None))?;
    let large_start = offs
        .checked_add(n * 4)
        .ok_or_else(|| diag("INDEX_SIZE_OVERFLOW", "index table size overflow", None))?;
    if data.len() < large_start + 40 {
        return Err(diag("INDEX_TRUNCATED", "index tables are truncated", None));
    }
    let large_count = data.len() - 40 - large_start;
    if !large_count.is_multiple_of(8) {
        return Err(diag(
            "INDEX_LAYOUT",
            "invalid 64-bit offset table length",
            None,
        ));
    }
    let mut entries: Vec<Entry> = Vec::with_capacity(n);
    let mut large = Vec::new();
    for i in 0..large_count / 8 {
        large.push(u64::from_be_bytes(
            data[large_start + i * 8..large_start + i * 8 + 8]
                .try_into()
                .unwrap(),
        ));
    }
    let mut last = [0u8; 20];
    let mut used_large = HashSet::new();
    let pack_checksum_at = data.len() - 40;
    for i in 0..n {
        let oid: [u8; 20] = data[names_start + i * 20..names_start + (i + 1) * 20]
            .try_into()
            .unwrap();
        if i > 0 && oid < last {
            return Err(diag("INDEX_OID_ORDER", "object ids are not sorted", None));
        }
        last = oid;
        let bucket = 8 + oid[0] as usize * 4;
        if be32(&data[bucket..bucket + 4]) <= i as u32 {
            return Err(diag(
                "INDEX_FANOUT",
                "object id disagrees with fanout table",
                None,
            ));
        }
        let raw = be32(&data[crcs + i * 4..crcs + i * 4 + 4]);
        let off = be32(&data[offs + i * 4..offs + i * 4 + 4]);
        let offset = if off & 0x80000000 != 0 {
            let slot = (off & 0x7fffffff) as usize;
            if !used_large.insert(slot) {
                return Err(diag(
                    "INDEX_OFFSET_TABLE",
                    "duplicate large offset reference",
                    None,
                ));
            }
            *large.get(slot).ok_or_else(|| {
                diag(
                    "INDEX_OFFSET_TABLE",
                    "large offset reference out of range",
                    None,
                )
            })?
        } else {
            off as u64
        };
        if offset < 12 || offset >= pack_checksum_at as u64 {
            return Err(diag(
                "INDEX_OFFSET_RANGE",
                "object offset outside pack data",
                Some(offset),
            ));
        }
        if i > 0 && offset == entries[i - 1].offset {
            return Err(diag(
                "INDEX_OFFSET_DUPLICATE",
                "duplicate object offset",
                Some(offset),
            ));
        }
        entries.push(Entry {
            offset,
            oid,
            crc: raw,
        });
    }
    if used_large.len() != large.len() {
        return Err(diag(
            "INDEX_OFFSET_TABLE",
            "unreferenced large offset entry",
            None,
        ));
    }
    Ok(entries)
}

pub fn parse_pack(data: &[u8]) -> Result<Pack, Diagnostic> {
    if data.len() < 32 {
        return Err(diag(
            "PACK_TRUNCATED",
            "pack shorter than header and trailer",
            None,
        ));
    }
    if &data[..4] != b"PACK" {
        return Err(diag("PACK_SIGNATURE", "expected PACK signature", Some(0)));
    }
    let version = be32(&data[4..8]);
    if version != 2 && version != 3 {
        return Err(diag("PACK_VERSION", "unsupported pack version", Some(4)));
    }
    let count = be32(&data[8..12]) as usize;
    let trailer_pos = data.len() - 20;
    let hash: [u8; 20] = Sha1::digest(&data[..trailer_pos]).into();
    let trailer: [u8; 20] = data[trailer_pos..].try_into().unwrap();
    if hash != trailer {
        return Err(diag(
            "PACK_CHECKSUM",
            "pack trailer checksum mismatch",
            Some(trailer_pos as u64),
        ));
    }
    let mut pos = 12usize;
    let mut objects = Vec::with_capacity(count);
    for _ in 0..count {
        let start = pos;
        let first = *data
            .get(pos)
            .ok_or_else(|| diag("PACK_TRUNCATED", "missing object header", Some(pos as u64)))?;
        pos += 1;
        let typ = (first >> 4) & 7;
        let mut size = (first & 15) as u64;
        let mut shift = 4u32;
        let mut byte = first;
        while byte & 0x80 != 0 {
            byte = *data
                .get(pos)
                .ok_or_else(|| diag("PACK_TRUNCATED", "truncated size header", Some(pos as u64)))?;
            pos += 1;
            if shift >= 64 || ((byte & 0x7f) as u64).checked_shl(shift).is_none() {
                return Err(diag(
                    "PACK_SIZE_OVERFLOW",
                    "object size overflows",
                    Some(start as u64),
                ));
            }
            size |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
        }
        if size > MAX_OBJECT as u64 {
            return Err(diag(
                "OBJECT_TOO_LARGE",
                "object exceeds configured bound",
                Some(start as u64),
            ));
        }
        let base = match typ {
            6 => {
                let b = *data.get(pos).ok_or_else(|| {
                    diag("PACK_TRUNCATED", "missing delta distance", Some(pos as u64))
                })?;
                pos += 1;
                let mut dist = (b & 0x7f) as u64;
                let mut c = b;
                while c & 0x80 != 0 {
                    c = *data.get(pos).ok_or_else(|| {
                        diag(
                            "PACK_TRUNCATED",
                            "truncated delta distance",
                            Some(pos as u64),
                        )
                    })?;
                    pos += 1;
                    dist = dist
                        .checked_add(1)
                        .and_then(|v| v.checked_shl(7))
                        .and_then(|v| v.checked_add((c & 0x7f) as u64))
                        .ok_or_else(|| {
                            diag(
                                "PACK_SIZE_OVERFLOW",
                                "delta distance overflow",
                                Some(start as u64),
                            )
                        })?;
                }
                Some(BaseRef::Offset(
                    (start as u64).checked_sub(dist).ok_or_else(|| {
                        diag(
                            "DELTA_BASE_OFFSET",
                            "delta base offset underflow",
                            Some(start as u64),
                        )
                    })?,
                ))
            }
            7 => {
                if pos + 20 > trailer_pos {
                    return Err(diag(
                        "PACK_TRUNCATED",
                        "truncated ref-delta base id",
                        Some(pos as u64),
                    ));
                }
                let x = data[pos..pos + 20].try_into().unwrap();
                pos += 20;
                Some(BaseRef::Oid(x))
            }
            _ => None,
        };
        let mut dec = ZlibDecoder::new(&data[pos..trailer_pos]);
        let mut out = Vec::with_capacity(size as usize);
        (&mut dec)
            .take(size.saturating_add(1))
            .read_to_end(&mut out)
            .map_err(|e| diag("PACK_DEFLATE", e.to_string(), Some(start as u64)))?;
        if out.len() != size as usize {
            return Err(diag(
                "PACK_OBJECT_SIZE",
                "inflated object size differs from header",
                Some(start as u64),
            ));
        }
        // Decoder consumption is recovered from the buffered cursor position via total_in.
        let consumed = dec.total_in() as usize;
        if consumed == 0 || pos + consumed > trailer_pos {
            return Err(diag(
                "PACK_DEFLATE",
                "invalid compressed stream length",
                Some(start as u64),
            ));
        }
        pos += consumed;
        let kind = typ;
        objects.push(PackObject {
            offset: start as u64,
            kind,
            data: out,
            base,
        });
    }
    if pos != trailer_pos {
        return Err(diag(
            "PACK_TRAILING_DATA",
            "bytes remain between objects and trailer",
            Some(pos as u64),
        ));
    }
    Ok(Pack { objects, trailer })
}

fn read_varint(data: &mut &[u8]) -> Result<usize, Diagnostic> {
    let mut n = 0usize;
    let mut shift = 0u32;
    loop {
        let b = *data
            .first()
            .ok_or_else(|| diag("DELTA_TRUNCATED", "truncated delta varint", None))?;
        *data = &data[1..];
        n |= ((b & 0x7f) as usize)
            .checked_shl(shift)
            .ok_or_else(|| diag("DELTA_SIZE_OVERFLOW", "delta varint overflow", None))?;
        if b & 0x80 == 0 {
            return Ok(n);
        }
        shift += 7;
        if shift >= usize::BITS {
            return Err(diag("DELTA_SIZE_OVERFLOW", "delta varint overflow", None));
        }
    }
}

pub fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, Diagnostic> {
    let mut d = delta;
    let base_len = read_varint(&mut d)?;
    let target = read_varint(&mut d)?;
    if base_len != base.len() {
        return Err(diag("DELTA_BASE_SIZE", "delta base size mismatch", None));
    }
    if target > MAX_OBJECT {
        return Err(diag(
            "OBJECT_TOO_LARGE",
            "delta target exceeds configured bound",
            None,
        ));
    }
    let mut out = Vec::with_capacity(target);
    while !d.is_empty() {
        let cmd = d[0];
        d = &d[1..];
        if cmd & 0x80 != 0 {
            let mut off = 0usize;
            let mut size = 0usize;
            for i in 0..4 {
                if cmd & (1 << i) != 0 {
                    off |= (*d
                        .first()
                        .ok_or_else(|| diag("DELTA_TRUNCATED", "truncated copy offset", None))?
                        as usize)
                        << (8 * i);
                    d = &d[1..];
                }
            }
            for i in 0..3 {
                if cmd & (1 << (4 + i)) != 0 {
                    size |= (*d
                        .first()
                        .ok_or_else(|| diag("DELTA_TRUNCATED", "truncated copy size", None))?
                        as usize)
                        << (8 * i);
                    d = &d[1..];
                }
            }
            if size == 0 {
                size = 0x10000;
            }
            let end = off
                .checked_add(size)
                .ok_or_else(|| diag("DELTA_SIZE_OVERFLOW", "copy range overflow", None))?;
            if end > base.len() {
                return Err(diag("DELTA_COPY_RANGE", "copy exceeds base object", None));
            }
            if out
                .len()
                .checked_add(size)
                .filter(|v| *v <= target)
                .is_none()
            {
                return Err(diag(
                    "DELTA_TARGET_SIZE",
                    "delta output exceeds target size",
                    None,
                ));
            }
            out.extend_from_slice(&base[off..end]);
        } else {
            if cmd == 0 {
                return Err(diag("DELTA_OPCODE", "reserved zero delta opcode", None));
            }
            let n = cmd as usize;
            if d.len() < n {
                return Err(diag("DELTA_TRUNCATED", "truncated inserted data", None));
            }
            if out.len().checked_add(n).filter(|v| *v <= target).is_none() {
                return Err(diag(
                    "DELTA_TARGET_SIZE",
                    "delta output exceeds target size",
                    None,
                ));
            }
            out.extend_from_slice(&d[..n]);
            d = &d[n..];
        }
    }
    if out.len() != target {
        return Err(diag(
            "DELTA_TARGET_SIZE",
            "delta output does not match target size",
            None,
        ));
    }
    Ok(out)
}

pub fn git_oid(kind: u8, data: &[u8]) -> [u8; 20] {
    let name = match kind {
        1 => "commit",
        2 => "tree",
        3 => "blob",
        4 => "tag",
        _ => "blob",
    };
    let mut h = Sha1::new();
    h.update(format!("{} {}\0", name, data.len()).as_bytes());
    h.update(data);
    h.finalize().into()
}
pub fn oid_hex(oid: &[u8]) -> String {
    hex(oid)
}

pub fn resolve(objects: &[PackObject], entries: &[Entry]) -> (Vec<(String, u64)>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let by_offset: HashMap<u64, &PackObject> = objects.iter().map(|o| (o.offset, o)).collect();
    let by_oid: HashMap<[u8; 20], u64> = entries.iter().map(|e| (e.oid, e.offset)).collect();
    let mut cache: HashMap<u64, (u8, Vec<u8>)> = HashMap::new();
    let mut visiting = HashSet::new();
    fn one(
        off: u64,
        map: &HashMap<u64, &PackObject>,
        by_oid: &HashMap<[u8; 20], u64>,
        cache: &mut HashMap<u64, (u8, Vec<u8>)>,
        vis: &mut HashSet<u64>,
        depth: usize,
    ) -> Result<(u8, Vec<u8>), Diagnostic> {
        if let Some(v) = cache.get(&off) {
            return Ok(v.clone());
        }
        if depth > MAX_DEPTH {
            return Err(diag(
                "DELTA_DEPTH",
                "delta chain exceeds depth limit",
                Some(off),
            ));
        }
        if !vis.insert(off) {
            return Err(diag("DELTA_CYCLE", "delta cycle detected", Some(off)));
        }
        let obj = *map.get(&off).ok_or_else(|| {
            diag(
                "DELTA_BASE_MISSING",
                "delta base offset is missing",
                Some(off),
            )
        })?;
        let result = match obj.kind {
            1..=4 => (obj.kind, obj.data.clone()),
            6 | 7 => {
                let base_off = match obj.base.as_ref() {
                    Some(BaseRef::Offset(v)) => *v,
                    Some(BaseRef::Oid(id)) => *by_oid.get(id).ok_or_else(|| {
                        diag(
                            "DELTA_BASE_MISSING",
                            "ref-delta base object missing from index",
                            Some(off),
                        )
                    })?,
                    None => {
                        return Err(diag(
                            "DELTA_BASE_MISSING",
                            "delta lacks base reference",
                            Some(off),
                        ))
                    }
                };
                let (k, b) = one(base_off, map, by_oid, cache, vis, depth + 1)?;
                (k, apply_delta(&b, &obj.data)?)
            }
            _ => {
                return Err(diag(
                    "PACK_OBJECT_TYPE",
                    "invalid resolved object type",
                    Some(off),
                ))
            }
        };
        vis.remove(&off);
        cache.insert(off, result.clone());
        Ok(result)
    }
    let mut good = Vec::new();
    let indexed_offsets: HashSet<u64> = entries.iter().map(|e| e.offset).collect();
    for o in objects {
        if !indexed_offsets.contains(&o.offset) {
            diagnostics.push(diag(
                "INDEX_PACK_MISMATCH",
                "pack object is absent from index",
                Some(o.offset),
            ));
        }
    }
    for o in objects {
        match one(o.offset, &by_offset, &by_oid, &mut cache, &mut visiting, 0) {
            Ok((k, data)) => {
                let oid = git_oid(k, &data);
                if let Some(e) = entries.iter().find(|e| e.offset == o.offset) {
                    if oid != e.oid {
                        let mut d = diag(
                            "OBJECT_HASH_MISMATCH",
                            "computed object id does not match index",
                            Some(o.offset),
                        );
                        d.oid = Some(oid_hex(&oid));
                        diagnostics.push(d);
                    } else {
                        good.push((oid_hex(&oid), o.offset));
                    }
                }
            }
            Err(e) => diagnostics.push(e),
        }
    }
    (good, diagnostics)
}
