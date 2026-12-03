use flate2::{Decompress, FlushDecompress, Status};
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read;

const HASH_LEN: usize = 20;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_pack_bytes: u64,
    pub max_index_bytes: u64,
    pub max_objects: u32,
    pub max_object_size: u64,
    pub max_total_inflated: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pack_bytes: 512 * 1024 * 1024,
            max_index_bytes: 256 * 1024 * 1024,
            max_objects: 2_000_000,
            max_object_size: 256 * 1024 * 1024,
            max_total_inflated: 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Audit {
    pub version: u32,
    pub object_count: u32,
    pub pack_checksum: String,
    pub pack_checksum_valid: bool,
    pub index: Option<IndexAudit>,
    pub reachable_objects: usize,
    pub missing_objects: Vec<String>,
    pub unreachable_objects: Vec<String>,
    pub duplicate_objects: Vec<String>,
    pub objects: Vec<ObjectSummary>,
}

#[derive(Debug, Serialize)]
pub struct ObjectSummary {
    pub offset: u64,
    pub id: String,
    pub object_type: String,
    pub size: usize,
}

#[derive(Debug, Serialize)]
pub struct IndexAudit {
    pub version: u32,
    pub object_count: u32,
    pub pack_checksum_matches: bool,
    pub offsets_match: bool,
    pub index_checksum_valid: bool,
}

#[derive(Debug)]
pub struct Error(pub String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn fail<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error(s.into()))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}
impl Kind {
    fn from_pack(n: u8) -> Option<Self> {
        match n {
            1 => Some(Self::Commit),
            2 => Some(Self::Tree),
            3 => Some(Self::Blob),
            4 => Some(Self::Tag),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }
}
struct Packed {
    offset: u64,
    kind: u8,
    data: Vec<u8>,
    base_offset: Option<u64>,
    base_id: Option<[u8; HASH_LEN]>,
}
struct Object {
    kind: Kind,
    data: Vec<u8>,
}

pub fn audit<R: Read>(
    input: R,
    index: Option<&[u8]>,
    roots: &[String],
    limits: Limits,
) -> Result<Audit, Error> {
    let mut bytes = Vec::new();
    input
        .take(limits.max_pack_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Error(format!("read pack: {e}")))?;
    if bytes.len() as u64 > limits.max_pack_bytes {
        return fail("pack exceeds max_pack_bytes");
    }
    if bytes.len() < 32 {
        return fail("truncated pack header or trailer at byte 0");
    }
    if &bytes[..4] != b"PACK" {
        return fail("invalid pack signature at byte 0");
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if !(2..=3).contains(&version) {
        return fail(format!("unsupported pack version {version} at byte 4"));
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    if count > limits.max_objects {
        return fail("object count exceeds max_objects at byte 8");
    }
    let trailer = bytes.len() - HASH_LEN;
    let sum = Sha1::digest(&bytes[..trailer]);
    if sum.as_slice() != &bytes[trailer..] {
        return fail(format!("pack checksum mismatch at byte {trailer}"));
    }

    let mut cursor = 12usize;
    let mut packed = Vec::with_capacity(count as usize);
    let mut total = 0u64;
    for _ in 0..count {
        let offset = cursor as u64;
        let start = cursor;
        let first = *bytes
            .get(cursor)
            .filter(|_| cursor < trailer)
            .ok_or_else(|| Error(format!("truncated object header at byte {cursor}")))?;
        cursor += 1;
        let kind = (first >> 4) & 7;
        let mut size = u64::from(first & 15);
        let mut shift = 4u32;
        let mut b = first;
        while b & 0x80 != 0 {
            b = *bytes
                .get(cursor)
                .filter(|_| cursor < trailer)
                .ok_or_else(|| Error(format!("truncated size varint at byte {cursor}")))?;
            cursor += 1;
            if shift >= 64 || u64::from(b & 0x7f) > (u64::MAX >> shift) {
                return fail(format!("size varint overflow at byte {start}"));
            }
            size |= u64::from(b & 0x7f) << shift;
            shift += 7;
        }
        if size > limits.max_object_size || size > usize::MAX as u64 {
            return fail(format!("object exceeds max_object_size at byte {start}"));
        }
        let mut base_offset = None;
        let mut base_id = None;
        if kind == 6 {
            let mut c = *bytes
                .get(cursor)
                .filter(|_| cursor < trailer)
                .ok_or_else(|| Error(format!("truncated ofs-delta base at byte {cursor}")))?;
            cursor += 1;
            let mut distance = u64::from(c & 0x7f);
            while c & 0x80 != 0 {
                c = *bytes
                    .get(cursor)
                    .filter(|_| cursor < trailer)
                    .ok_or_else(|| Error(format!("truncated ofs-delta base at byte {cursor}")))?;
                cursor += 1;
                distance = distance
                    .checked_add(1)
                    .and_then(|v| v.checked_mul(128))
                    .and_then(|v| v.checked_add(u64::from(c & 0x7f)))
                    .ok_or_else(|| Error(format!("ofs-delta base overflow at byte {start}")))?;
            }
            if distance == 0 || distance > offset {
                return fail(format!("ofs-delta base outside pack at byte {start}"));
            }
            base_offset = Some(offset - distance);
        } else if kind == 7 {
            if cursor + HASH_LEN > trailer {
                return fail(format!("truncated ref-delta base id at byte {cursor}"));
            }
            base_id = Some(bytes[cursor..cursor + HASH_LEN].try_into().unwrap());
            cursor += HASH_LEN;
        } else if !(1..=4).contains(&kind) {
            return fail(format!("reserved object type {kind} at byte {start}"));
        }

        let mut decoder = Decompress::new(true);
        let mut data = Vec::with_capacity((size as usize).min(65536));
        let mut scratch = [0u8; 8192];
        loop {
            if cursor >= trailer {
                return fail(format!("truncated zlib stream at byte {cursor}"));
            }
            let before_in = decoder.total_in();
            let before_out = decoder.total_out();
            let status = decoder
                .decompress(&bytes[cursor..trailer], &mut scratch, FlushDecompress::None)
                .map_err(|e| Error(format!("invalid zlib stream at byte {cursor}: {e}")))?;
            let consumed = (decoder.total_in() - before_in) as usize;
            let made = (decoder.total_out() - before_out) as usize;
            cursor += consumed;
            data.extend_from_slice(&scratch[..made]);
            total = total
                .checked_add(made as u64)
                .ok_or_else(|| Error("inflated byte count overflow".into()))?;
            if data.len() as u64 > size {
                return fail(format!(
                    "inflated object exceeds declared size at byte {start}"
                ));
            }
            if total > limits.max_total_inflated {
                return fail(format!(
                    "inflated bytes exceed max_total_inflated at byte {start}"
                ));
            }
            if status == Status::StreamEnd {
                break;
            }
            if consumed == 0 && made == 0 {
                return fail(format!("zlib decoder made no progress at byte {cursor}"));
            }
        }
        if data.len() as u64 != size {
            return fail(format!("object size mismatch at byte {start}"));
        }
        packed.push(Packed {
            offset,
            kind,
            data,
            base_offset,
            base_id,
        });
    }
    if cursor != trailer {
        return fail(format!(
            "{} unparsed bytes at byte {cursor}",
            trailer - cursor
        ));
    }

    let index_audit = index
        .map(|i| inspect_index(i, &sum, &packed, limits.max_index_bytes))
        .transpose()?;
    if index_audit
        .as_ref()
        .is_some_and(|i| !i.pack_checksum_matches || !i.offsets_match || !i.index_checksum_valid)
    {
        return fail("pack index consistency failure");
    }
    let mut by_offset = HashMap::new();
    for (i, entry) in packed.iter().enumerate() {
        by_offset.insert(entry.offset, i);
    }
    let mut resolved: Vec<Option<Object>> = (0..packed.len()).map(|_| None).collect();
    let mut ids: Vec<Option<[u8; HASH_LEN]>> = vec![None; packed.len()];
    let mut pending: HashSet<usize> = (0..packed.len()).collect();
    while !pending.is_empty() {
        let mut progressed = false;
        let candidates: Vec<usize> = pending.iter().copied().collect();
        for i in candidates {
            let entry = &packed[i];
            let base = if entry.kind == 6 {
                by_offset
                    .get(&entry.base_offset.unwrap())
                    .and_then(|j| resolved[*j].as_ref())
            } else if entry.kind == 7 {
                entry
                    .base_id
                    .and_then(|id| ids.iter().position(|candidate| *candidate == Some(id)))
                    .and_then(|j| resolved[j].as_ref())
            } else {
                None
            };
            let object = if let Some(kind) = Kind::from_pack(entry.kind) {
                Some(Object {
                    kind,
                    data: entry.data.clone(),
                })
            } else if let Some(base) = base {
                Some(Object {
                    kind: base.kind,
                    data: apply_delta(&base.data, &entry.data, limits.max_object_size as usize)
                        .map_err(|e| Error(format!("delta at byte {}: {}", entry.offset, e)))?,
                })
            } else {
                None
            };
            if let Some(object) = object {
                if entry.kind == 6 && !by_offset.contains_key(&entry.base_offset.unwrap()) {
                    return fail(format!("ofs-delta base missing at byte {}", entry.offset));
                }
                let mut hasher = Sha1::new();
                hasher.update(format!("{} {}\0", object.kind.name(), object.data.len()).as_bytes());
                hasher.update(&object.data);
                ids[i] = Some(hasher.finalize().into());
                resolved[i] = Some(object);
                pending.remove(&i);
                progressed = true;
            }
        }
        if !progressed {
            return fail(format!(
                "unresolved delta dependencies at byte {}",
                packed[*pending.iter().min().unwrap()].offset
            ));
        }
    }
    let mut objects_by_id: HashMap<[u8; HASH_LEN], Object> = HashMap::new();
    let mut summaries = Vec::with_capacity(packed.len());
    for (i, entry) in packed.iter().enumerate() {
        let id = ids[i].unwrap();
        let object = resolved[i].take().unwrap();
        summaries.push(ObjectSummary {
            offset: entry.offset,
            id: hex(&id),
            object_type: object.kind.name().into(),
            size: object.data.len(),
        });
        objects_by_id.insert(id, object);
    }
    if let (Some(data), Some(idx)) = (index, index_audit.as_ref()) {
        verify_index_objects(data, idx.version, &summaries)?;
    }
    let graph = reachability(roots, &objects_by_id)?;
    let mut id_counts = std::collections::BTreeMap::<String, usize>::new();
    for object in &summaries {
        *id_counts.entry(object.id.clone()).or_default() += 1;
    }
    let all_ids: BTreeSet<String> = id_counts.keys().cloned().collect();
    let duplicate_objects = id_counts
        .iter()
        .filter(|(_, count)| **count > 1)
        .map(|(id, _)| id.clone())
        .collect();
    let reachable_ids: HashSet<String> = graph.reachable.iter().map(|id| hex(id)).collect();
    let unreachable = all_ids
        .into_iter()
        .filter(|id| !reachable_ids.contains(id))
        .collect();
    summaries.sort_by_key(|o| o.offset);
    Ok(Audit {
        version,
        object_count: count,
        pack_checksum: hex(&sum),
        pack_checksum_valid: true,
        index: index_audit,
        reachable_objects: graph.reachable.len(),
        missing_objects: graph.missing.into_iter().map(|id| hex(&id)).collect(),
        unreachable_objects: unreachable,
        duplicate_objects,
        objects: summaries,
    })
}

fn read_varint(data: &[u8], cursor: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let b = *data.get(*cursor).ok_or("truncated delta size")?;
        *cursor += 1;
        if shift >= 64 || u64::from(b & 0x7f) > (u64::MAX >> shift) {
            return Err("delta size overflow".into());
        }
        value |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

fn apply_delta(base: &[u8], delta: &[u8], max_size: usize) -> Result<Vec<u8>, String> {
    let mut c = 0;
    let base_size = read_varint(delta, &mut c)?;
    let result_size = read_varint(delta, &mut c)?;
    if base_size != base.len() as u64 {
        return Err("base size mismatch".into());
    }
    if result_size > max_size as u64 || result_size > usize::MAX as u64 {
        return Err("result exceeds max_object_size".into());
    }
    let mut out = Vec::with_capacity(result_size as usize);
    while c < delta.len() {
        let op = delta[c];
        c += 1;
        if op & 0x80 != 0 {
            let mut offset = 0usize;
            let mut size = 0usize;
            for i in 0..4 {
                if op & (1 << i) != 0 {
                    offset |= usize::from(*delta.get(c).ok_or("truncated copy offset")?) << (8 * i);
                    c += 1;
                }
            }
            for i in 0..3 {
                if op & (1 << (4 + i)) != 0 {
                    size |= usize::from(*delta.get(c).ok_or("truncated copy size")?) << (8 * i);
                    c += 1;
                }
            }
            if size == 0 {
                size = 0x10000;
            }
            let end = offset.checked_add(size).ok_or("copy range overflow")?;
            if end > base.len() {
                return Err("copy range outside base".into());
            }
            if out
                .len()
                .checked_add(size)
                .filter(|n| *n <= result_size as usize)
                .is_none()
            {
                return Err("delta output exceeds declared size".into());
            }
            out.extend_from_slice(&base[offset..end]);
        } else {
            if op == 0 {
                return Err("invalid zero delta opcode".into());
            }
            let end = c.checked_add(op as usize).ok_or("insert length overflow")?;
            let literal = delta.get(c..end).ok_or("truncated delta insert")?;
            if out
                .len()
                .checked_add(literal.len())
                .filter(|n| *n <= result_size as usize)
                .is_none()
            {
                return Err("delta output exceeds declared size".into());
            }
            out.extend_from_slice(literal);
            c = end;
        }
    }
    if out.len() != result_size as usize {
        return Err("delta result size mismatch".into());
    }
    Ok(out)
}

fn inspect_index(
    data: &[u8],
    pack_sum: &[u8],
    entries: &[Packed],
    max_bytes: u64,
) -> Result<IndexAudit, Error> {
    if data.len() as u64 > max_bytes {
        return fail("index exceeds max_index_bytes");
    }
    let (version, fanout_start) = if data.starts_with(&[0xff, b't', b'O', b'c']) {
        if data.len() < 8 {
            return fail("truncated v2 index header at byte 0");
        }
        let v = u32::from_be_bytes(data[4..8].try_into().unwrap());
        if v != 2 {
            return fail(format!("unsupported index version {v} at byte 4"));
        }
        (2, 8)
    } else {
        (1, 0)
    };
    let minimum = fanout_start + 1024 + HASH_LEN * 2;
    if data.len() < minimum {
        return fail("truncated index fanout or checksums at byte 0");
    }
    let mut fanout = [0u32; 256];
    for (i, x) in fanout.iter_mut().enumerate() {
        *x = u32::from_be_bytes(
            data[fanout_start + i * 4..fanout_start + i * 4 + 4]
                .try_into()
                .unwrap(),
        );
    }
    if fanout.windows(2).any(|w| w[0] > w[1]) || fanout[255] as usize != entries.len() {
        return fail("index fanout inconsistent at byte 0");
    }
    let n = entries.len();
    let names_start = fanout_start + 1024;
    let base_end = if version == 1 {
        names_start.checked_add(
            n.checked_mul(HASH_LEN + 4)
                .ok_or_else(|| Error("index table size overflow".into()))?,
        )
    } else {
        names_start.checked_add(
            n.checked_mul(HASH_LEN + 8)
                .ok_or_else(|| Error("index table size overflow".into()))?,
        )
    }
    .ok_or_else(|| Error("index table size overflow".into()))?;
    if data.len() < base_end + HASH_LEN * 2 {
        return fail(format!("truncated index tables at byte {names_start}"));
    }
    let mut indexed = Vec::<([u8; HASH_LEN], u64)>::with_capacity(n);
    let (offsets_start, large_start, large_count) = if version == 1 {
        for row in data[names_start..base_end]
            .as_chunks::<{ HASH_LEN + 4 }>()
            .0
        {
            indexed.push((
                row[..HASH_LEN].try_into().unwrap(),
                u64::from(u32::from_be_bytes(row[HASH_LEN..].try_into().unwrap())),
            ));
        }
        (base_end, base_end, 0)
    } else {
        let crc_start = names_start + n * HASH_LEN;
        let offsets_start = crc_start + n * 4;
        for id in data[names_start..names_start + n * HASH_LEN]
            .as_chunks::<HASH_LEN>()
            .0
        {
            indexed.push((*id, 0));
        }
        let slots = data[offsets_start..offsets_start + n * 4]
            .as_chunks::<4>()
            .0;
        let count = slots
            .iter()
            .filter(|slot| u32::from_be_bytes(**slot) & 0x8000_0000 != 0)
            .count();
        (offsets_start, offsets_start + n * 4, count)
    };
    if indexed.windows(2).any(|w| w[0].0 > w[1].0) {
        return fail(format!(
            "index object IDs are not sorted at byte {names_start}"
        ));
    }
    let expected = large_start
        .checked_add(
            large_count
                .checked_mul(8)
                .ok_or_else(|| Error("index size overflow".into()))?,
        )
        .and_then(|x| x.checked_add(HASH_LEN * 2))
        .ok_or_else(|| Error("index size overflow".into()))?;
    if data.len() != expected {
        return fail(format!("index length inconsistent at byte {expected}"));
    }
    if version == 2 {
        let slots = data[offsets_start..offsets_start + n * 4]
            .as_chunks::<4>()
            .0;
        for (i, slot) in slots.iter().enumerate() {
            let raw = u32::from_be_bytes(*slot);
            let off = if raw & 0x8000_0000 == 0 {
                u64::from(raw)
            } else {
                let large_index = (raw & 0x7fff_ffff) as usize;
                if large_index >= large_count {
                    return fail(format!(
                        "large offset reference out of range at byte {}",
                        offsets_start + i * 4
                    ));
                }
                u64::from_be_bytes(
                    data[large_start + large_index * 8..large_start + large_index * 8 + 8]
                        .try_into()
                        .unwrap(),
                )
            };
            indexed[i].1 = off;
        }
    }
    let sums_at = expected - HASH_LEN * 2;
    let pack_matches = data[sums_at..sums_at + HASH_LEN] == *pack_sum;
    let index_valid =
        Sha1::digest(&data[..expected - HASH_LEN]).as_slice() == &data[expected - HASH_LEN..];
    let mut idx_offsets: Vec<u64> = indexed.iter().map(|row| row.1).collect();
    let mut pack_offsets: Vec<u64> = entries.iter().map(|e| e.offset).collect();
    idx_offsets.sort_unstable();
    pack_offsets.sort_unstable();
    Ok(IndexAudit {
        version,
        object_count: fanout[255],
        pack_checksum_matches: pack_matches,
        offsets_match: idx_offsets == pack_offsets,
        index_checksum_valid: index_valid,
    })
}

fn verify_index_objects(data: &[u8], version: u32, entries: &[ObjectSummary]) -> Result<(), Error> {
    let fanout_start = if version == 2 { 8 } else { 0 };
    let names_start = fanout_start + 1024;
    let mut ids: Vec<[u8; HASH_LEN]> = entries
        .iter()
        .map(|entry| {
            let mut id = [0; HASH_LEN];
            for (i, byte) in id.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&entry.id[i * 2..i * 2 + 2], 16).unwrap();
            }
            id
        })
        .collect();
    ids.sort_unstable();
    if version == 2 {
        let stored = &data[names_start..names_start + entries.len() * HASH_LEN];
        let expected: Vec<u8> = ids.iter().flat_map(|id| id.iter().copied()).collect();
        if expected.as_slice() != stored {
            return fail(format!(
                "index object IDs do not match pack at byte {names_start}"
            ));
        }
    } else {
        let mut by_offset: HashMap<u64, [u8; HASH_LEN]> = HashMap::new();
        for entry in entries {
            let mut id = [0; HASH_LEN];
            for (i, byte) in id.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&entry.id[i * 2..i * 2 + 2], 16).unwrap();
            }
            by_offset.insert(entry.offset, id);
        }
        for (i, row) in data[names_start..names_start + entries.len() * (HASH_LEN + 4)]
            .as_chunks::<{ HASH_LEN + 4 }>()
            .0
            .iter()
            .enumerate()
        {
            let id: [u8; HASH_LEN] = row[..HASH_LEN].try_into().unwrap();
            let offset = u64::from(u32::from_be_bytes(row[HASH_LEN..].try_into().unwrap()));
            if by_offset.get(&offset) != Some(&id) {
                return fail(format!("index object ID or offset mismatch at row {i}"));
            }
        }
    }
    let mut counts = [0u32; 256];
    for id in ids {
        counts[id[0] as usize] += 1;
    }
    let mut sum = 0u32;
    for (bucket, count) in counts.iter_mut().enumerate() {
        sum = sum
            .checked_add(*count)
            .ok_or_else(|| Error("index fanout overflow".into()))?;
        let stored = u32::from_be_bytes(
            data[fanout_start + bucket * 4..fanout_start + bucket * 4 + 4]
                .try_into()
                .unwrap(),
        );
        if stored != sum {
            return fail(format!(
                "index fanout mismatch at byte {}",
                fanout_start + bucket * 4
            ));
        }
        *count = sum;
    }
    Ok(())
}

fn parse_id(s: &str) -> Result<[u8; HASH_LEN], Error> {
    if s.len() != HASH_LEN * 2 {
        return fail(format!(
            "root object ID must contain 40 hex characters: {s}"
        ));
    }
    let mut id = [0; HASH_LEN];
    for (i, slot) in id.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
            .map_err(|_| Error(format!("invalid root object ID: {s}")))?;
    }
    Ok(id)
}

fn reachability(
    roots: &[String],
    objects: &HashMap<[u8; HASH_LEN], Object>,
) -> Result<Reachability, Error> {
    let mut queue = VecDeque::new();
    for root in roots {
        queue.push_back(parse_id(root)?);
    }
    let mut seen = HashSet::new();
    let mut missing = BTreeSet::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        let Some(object) = objects.get(&id) else {
            missing.insert(id);
            continue;
        };
        let text = match object.kind {
            Kind::Commit | Kind::Tag => Some(std::str::from_utf8(&object.data).map_err(|_| {
                Error(format!(
                    "non-UTF8 {} object {}",
                    object.kind.name(),
                    hex(&id)
                ))
            })?),
            _ => None,
        };
        if let Some(text) = text {
            for line in text.lines() {
                let candidate = if line.starts_with("tree ")
                    || line.starts_with("parent ")
                    || line.starts_with("object ")
                {
                    line.split_once(' ').map(|(_, id)| id)
                } else {
                    None
                };
                if let Some(value) = candidate {
                    queue.push_back(parse_id(value)?);
                }
                if line.is_empty() {
                    break;
                }
            }
        }
        if object.kind == Kind::Tree {
            parse_tree_links(&object.data, &mut queue)?;
        }
    }
    Ok(Reachability {
        reachable: seen,
        missing,
    })
}

struct Reachability {
    reachable: HashSet<[u8; HASH_LEN]>,
    missing: BTreeSet<[u8; HASH_LEN]>,
}

fn parse_tree_links(data: &[u8], queue: &mut VecDeque<[u8; HASH_LEN]>) -> Result<(), Error> {
    let mut c = 0;
    while c < data.len() {
        let mode_end = data[c..]
            .iter()
            .position(|b| *b == b' ')
            .map(|n| c + n)
            .ok_or_else(|| Error("malformed tree entry mode".into()))?;
        let name_end = data[mode_end + 1..]
            .iter()
            .position(|b| *b == 0)
            .map(|n| mode_end + 1 + n)
            .ok_or_else(|| Error("malformed tree entry name".into()))?;
        let hash_start = name_end + 1;
        let hash_end = hash_start
            .checked_add(HASH_LEN)
            .ok_or_else(|| Error("tree entry overflow".into()))?;
        let raw = data
            .get(hash_start..hash_end)
            .ok_or_else(|| Error("truncated tree entry object ID".into()))?;
        let mut id = [0; HASH_LEN];
        id.copy_from_slice(raw);
        queue.push_back(id);
        c = hash_end;
    }
    Ok(())
}

/// Build a basic pack fixture containing ordinary (non-delta) objects for tests.
pub fn build_pack_fixture(entries: &[(u8, &[u8])]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (kind, data) in entries {
        let mut size = data.len() as u64;
        let mut first = (*kind << 4) | (size as u8 & 15);
        size >>= 4;
        if size != 0 {
            first |= 0x80;
        }
        pack.push(first);
        while size != 0 {
            let mut b = (size & 127) as u8;
            size >>= 7;
            if size != 0 {
                b |= 128;
            }
            pack.push(b);
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        pack.extend_from_slice(&encoder.finish().unwrap());
    }
    let sum = Sha1::digest(&pack);
    pack.extend_from_slice(&sum);
    pack
}

/// Build a pack with a blob followed by an offset-delta blob derived from it.
pub fn build_delta_fixture(base: &[u8], result: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    fn varint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut b = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                b |= 0x80;
            }
            out.push(b);
            if n == 0 {
                return out;
            }
        }
    }
    let mut delta = varint(base.len() as u64);
    delta.extend(varint(result.len() as u64));
    let common = base.iter().zip(result).take_while(|(a, b)| a == b).count();
    if common > 0 {
        let mut opcode = 0x80;
        for i in 0..4 {
            if (0usize >> (8 * i)) & 0xff != 0 {
                opcode |= 1 << i;
            }
        }
        for i in 0..3 {
            if (common >> (8 * i)) & 0xff != 0 {
                opcode |= 1 << (4 + i);
            }
        }
        delta.push(opcode);
        for i in 0..4 {
            if opcode & (1 << i) != 0 {
                delta.push(0);
            }
        }
        for i in 0..3 {
            if opcode & (1 << (4 + i)) != 0 {
                delta.push((common >> (8 * i)) as u8);
            }
        }
    }
    let literal = &result[common..];
    if !literal.is_empty() {
        delta.push(literal.len() as u8);
        delta.extend_from_slice(literal);
    }
    let mut pack = b"PACK\0\0\0\x02\0\0\0\x02".to_vec();
    let base_offset = pack.len();
    pack.push(0x30 | (base.len() as u8 & 15));
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(base).unwrap();
    pack.extend_from_slice(&encoder.finish().unwrap());
    let delta_offset = pack.len();
    let mut size = delta.len() as u64;
    let mut first = 0x60 | (size as u8 & 15);
    size >>= 4;
    if size != 0 {
        first |= 0x80;
    }
    pack.push(first);
    while size != 0 {
        let mut b = (size & 127) as u8;
        size >>= 7;
        if size != 0 {
            b |= 128;
        }
        pack.push(b);
    }
    let distance = delta_offset - base_offset;
    pack.push(distance as u8);
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&delta).unwrap();
    pack.extend_from_slice(&encoder.finish().unwrap());
    let checksum = Sha1::digest(&pack);
    pack.extend_from_slice(&checksum);
    pack
}

/// Build a pack with a blob followed by a reference-delta blob derived from it.
pub fn build_ref_delta_fixture(base: &[u8], result: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    fn varint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut b = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                b |= 0x80;
            }
            out.push(b);
            if n == 0 {
                return out;
            }
        }
    }
    let mut delta = varint(base.len() as u64);
    delta.extend(varint(result.len() as u64));
    let common = base.iter().zip(result).take_while(|(a, b)| a == b).count();
    if common > 0 {
        let mut opcode = 0x80;
        for i in 0..3 {
            if (common >> (8 * i)) & 0xff != 0 {
                opcode |= 1 << (4 + i);
            }
        }
        delta.push(opcode);
        for i in 0..3 {
            if opcode & (1 << (4 + i)) != 0 {
                delta.push((common >> (8 * i)) as u8);
            }
        }
    }
    let literal = &result[common..];
    if !literal.is_empty() {
        delta.push(literal.len() as u8);
        delta.extend_from_slice(literal);
    }
    let mut pack = b"PACK\0\0\0\x02\0\0\0\x02".to_vec();
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(base).unwrap();
    pack.push(0x30 | (base.len() as u8 & 15));
    pack.extend_from_slice(&encoder.finish().unwrap());
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", base.len()).as_bytes());
    hasher.update(base);
    pack.push(0x70 | (delta.len() as u8 & 15));
    pack.extend_from_slice(&hasher.finalize());
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&delta).unwrap();
    pack.extend_from_slice(&encoder.finish().unwrap());
    let checksum = Sha1::digest(&pack);
    pack.extend_from_slice(&checksum);
    pack
}
