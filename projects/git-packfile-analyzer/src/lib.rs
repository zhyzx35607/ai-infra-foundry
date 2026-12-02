use flate2::{Decompress, FlushDecompress, Status};
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::io::Read;

const PACK_MAGIC: &[u8; 4] = b"PACK";
const SHA1_LEN: usize = 20;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_pack_bytes: u64,
    pub max_objects: u32,
    pub max_object_size: u64,
    pub max_total_inflated: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pack_bytes: 512 * 1024 * 1024,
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
    pub entries: Vec<Entry>,
    pub index: Option<IndexAudit>,
    pub analysis: ChainAnalysis,
}

#[derive(Debug, Serialize)]
pub struct ChainAnalysis {
    pub resolved_objects: u32,
    pub unresolved_references: u32,
    pub max_depth: u32,
    pub total_reconstruction_work_bytes: u64,
    pub objects: Vec<ObjectFinding>,
}
#[derive(Debug, Serialize)]
pub struct ObjectFinding {
    pub offset: u64,
    pub delta_base_offset: Option<u64>,
    pub chain_depth: Option<u32>,
    pub reconstruction_work_bytes: Option<u64>,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub offset: u64,
    pub object_type: String,
    pub declared_size: u64,
    pub compressed_size: u64,
    pub reference: Option<String>,
    pub base_offset: Option<u64>,
    pub boundary_valid: bool,
}

#[derive(Debug, Serialize)]
pub struct IndexAudit {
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

fn fail<T>(message: impl Into<String>) -> Result<T, Error> {
    Err(Error(message.into()))
}

fn read_exact<R: Read>(r: &mut R, buf: &mut [u8], what: &str) -> Result<(), Error> {
    r.read_exact(buf)
        .map_err(|e| Error(format!("truncated {what}: {e}")))
}

fn read_byte<R: Read>(r: &mut R, what: &str) -> Result<u8, Error> {
    let mut b = [0];
    read_exact(r, &mut b, what)?;
    Ok(b[0])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn inspect<R: Read>(input: R, index: Option<&[u8]>, limits: Limits) -> Result<Audit, Error> {
    let mut bytes = Vec::new();
    input
        .take(limits.max_pack_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Error(format!("read pack: {e}")))?;
    if bytes.len() as u64 > limits.max_pack_bytes {
        return fail("pack exceeds max_pack_bytes");
    }
    if bytes.len() < 12 + SHA1_LEN {
        return fail("truncated pack header or trailer");
    }
    let trailer_start = bytes.len() - SHA1_LEN;
    if &bytes[..4] != PACK_MAGIC {
        return fail("invalid pack signature");
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 && version != 3 {
        return fail(format!("unsupported pack version {version}"));
    }
    let object_count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    if object_count > limits.max_objects {
        return fail("object count exceeds max_objects");
    }
    let pack_checksum = bytes[trailer_start..].to_vec();
    let calculated = Sha1::digest(&bytes[..trailer_start]);
    let checksum_valid = calculated.as_slice() == pack_checksum;
    if !checksum_valid {
        return fail("pack checksum mismatch");
    }

    let mut cursor = 12usize;
    let mut entries = Vec::with_capacity(object_count as usize);
    let mut inflated_total = 0u64;
    for _ in 0..object_count {
        let offset = cursor as u64;
        let first = *bytes
            .get(cursor)
            .ok_or_else(|| Error("truncated object header".into()))?;
        cursor += 1;
        let kind = (first >> 4) & 7;
        let mut size = u64::from(first & 0x0f);
        let mut shift = 4u32;
        let mut current = first;
        while current & 0x80 != 0 {
            current = *bytes
                .get(cursor)
                .ok_or_else(|| Error("truncated object size varint".into()))?;
            cursor += 1;
            if shift >= 64 || u64::from(current & 0x7f) > (u64::MAX >> shift) {
                return fail("object size varint overflow");
            }
            size |= u64::from(current & 0x7f) << shift;
            shift += 7;
        }
        if size > limits.max_object_size {
            return fail("object exceeds max_object_size");
        }
        let mut reference = None;
        let mut base_offset = None;
        match kind {
            1..=4 => {}
            6 => {
                let mut c = read_byte(&mut &bytes[cursor..trailer_start], "offset delta base")?;
                cursor += 1;
                let mut distance = u64::from(c & 0x7f);
                while c & 0x80 != 0 {
                    c = *bytes
                        .get(cursor)
                        .ok_or_else(|| Error("truncated offset delta base".into()))?;
                    cursor += 1;
                    distance = distance
                        .checked_add(1)
                        .and_then(|d| d.checked_shl(7))
                        .and_then(|d| d.checked_add(u64::from(c & 0x7f)))
                        .ok_or_else(|| Error("offset delta base overflow".into()))?;
                }
                if distance == 0 || distance > offset {
                    return fail("offset delta base points outside pack");
                }
                base_offset = Some(offset - distance);
            }
            7 => {
                if cursor + SHA1_LEN > trailer_start {
                    return fail("truncated reference delta object id");
                }
                reference = Some(hex(&bytes[cursor..cursor + SHA1_LEN]));
                cursor += SHA1_LEN;
            }
            _ => return fail(format!("reserved object type {kind}")),
        }
        let mut decoder = Decompress::new(true);
        let mut produced = 0u64;
        let mut consumed = 0usize;
        let mut out = [0u8; 8192];
        loop {
            if cursor >= trailer_start {
                return fail("truncated zlib object stream");
            }
            let before_in = decoder.total_in();
            let before_out = decoder.total_out();
            let status = decoder
                .decompress(
                    &bytes[cursor..trailer_start],
                    &mut out,
                    FlushDecompress::None,
                )
                .map_err(|e| Error(format!("invalid zlib object stream: {e}")))?;
            let used = (decoder.total_in() - before_in) as usize;
            let made = decoder.total_out() - before_out;
            cursor += used;
            consumed += used;
            produced = produced
                .checked_add(made)
                .ok_or_else(|| Error("inflated size overflow".into()))?;
            if produced > size {
                return fail("inflated object exceeds declared size");
            }
            inflated_total = inflated_total
                .checked_add(made)
                .ok_or_else(|| Error("total inflated size overflow".into()))?;
            if inflated_total > limits.max_total_inflated {
                return fail("total inflated bytes exceed max_total_inflated");
            }
            if status == Status::StreamEnd {
                break;
            }
            if used == 0 && made == 0 {
                return fail("zlib decoder made no progress");
            }
        }
        if produced != size {
            return fail(format!(
                "object at offset {offset} inflated to {produced} bytes, declared {size}"
            ));
        }
        entries.push(Entry {
            offset,
            object_type: match kind {
                1 => "commit",
                2 => "tree",
                3 => "blob",
                4 => "tag",
                6 => "ofs_delta",
                _ => "ref_delta",
            }
            .into(),
            declared_size: size,
            compressed_size: consumed as u64,
            reference,
            base_offset,
            boundary_valid: true,
        });
    }
    if cursor != trailer_start {
        return fail(format!(
            "{} unparsed bytes before pack checksum",
            trailer_start - cursor
        ));
    }
    let index_audit = index
        .map(|data| inspect_index(data, object_count, &pack_checksum, &entries))
        .transpose()?;
    let analysis = analyze(&entries, object_count);
    Ok(Audit {
        version,
        object_count,
        pack_checksum: hex(&pack_checksum),
        pack_checksum_valid: checksum_valid,
        entries,
        index: index_audit,
        analysis,
    })
}

fn analyze(entries: &[Entry], object_count: u32) -> ChainAnalysis {
    use std::collections::HashMap;
    let offsets: HashMap<u64, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.offset, i))
        .collect();
    let mut findings = Vec::with_capacity(entries.len());
    let mut max_depth = 0;
    let mut total = 0u64;
    let mut unresolved = 0;
    for e in entries {
        let base = e.base_offset.and_then(|o| offsets.get(&o).copied());
        let diagnostic = if e.reference.is_some() {
            unresolved += 1;
            Some("unresolved_ref_base".to_string())
        } else if e.base_offset.is_some() && base.is_none() {
            unresolved += 1;
            Some("missing_offset_base".to_string())
        } else {
            None
        };
        let depth = if e.object_type == "ofs_delta" && base.is_some() {
            Some(1)
        } else if e.object_type == "ofs_delta" {
            None
        } else {
            Some(0)
        };
        let work = depth.map(|_| e.declared_size);
        if let Some(d) = depth {
            max_depth = max_depth.max(d);
        }
        if let Some(w) = work {
            total = total.saturating_add(w);
        }
        findings.push(ObjectFinding {
            offset: e.offset,
            delta_base_offset: e.base_offset,
            chain_depth: depth,
            reconstruction_work_bytes: work,
            diagnostic,
        });
    }
    ChainAnalysis {
        resolved_objects: object_count.saturating_sub(unresolved),
        unresolved_references: unresolved,
        max_depth,
        total_reconstruction_work_bytes: total,
        objects: findings,
    }
}

fn inspect_index(
    data: &[u8],
    count: u32,
    pack_checksum: &[u8],
    entries: &[Entry],
) -> Result<IndexAudit, Error> {
    if data.len() < 8 + 1024 + 2 * SHA1_LEN {
        return fail("truncated pack index");
    }
    if data[..4] != [0xff, b't', b'O', b'c'] {
        return fail("unsupported index version 1");
    }
    let version = u32::from_be_bytes(data[4..8].try_into().unwrap());
    if version != 2 {
        return fail(format!("unsupported index version {version}"));
    }
    let mut fanout = [0u32; 256];
    for (i, value) in fanout.iter_mut().enumerate() {
        let start = 8 + i * 4;
        *value = u32::from_be_bytes(data[start..start + 4].try_into().unwrap());
    }
    if fanout[255] != count || fanout.windows(2).any(|w| w[0] > w[1]) {
        return fail("index fanout object count is inconsistent");
    }
    let n = count as usize;
    let offsets_start = 8 + 1024 + n * (SHA1_LEN + 4);
    let offsets_end = offsets_start
        .checked_add(n * 4)
        .ok_or_else(|| Error("index size overflow".into()))?;
    if data.len() < offsets_end + 2 * SHA1_LEN {
        return fail("truncated index tables");
    }
    let large_count = data[offsets_start..offsets_end]
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|b| u32::from_be_bytes(**b) & 0x8000_0000 != 0)
        .count();
    let expected_len = offsets_end + large_count * 8 + 2 * SHA1_LEN;
    if data.len() != expected_len {
        return fail("index length does not match its tables");
    }
    let pack_checksum_matches =
        data[expected_len - 2 * SHA1_LEN..expected_len - SHA1_LEN] == *pack_checksum;
    let index_checksum_valid = Sha1::digest(&data[..expected_len - SHA1_LEN]).as_slice()
        == &data[expected_len - SHA1_LEN..];
    let mut index_offsets = Vec::with_capacity(n);
    for slot in data[offsets_start..offsets_end].as_chunks::<4>().0 {
        let raw = u32::from_be_bytes(*slot);
        let offset = if raw & 0x8000_0000 == 0 {
            u64::from(raw)
        } else {
            let large_index = (raw & 0x7fff_ffff) as usize;
            let start = offsets_end + large_index * 8;
            if large_index >= large_count {
                return fail("index large-offset reference is out of range");
            }
            u64::from_be_bytes(data[start..start + 8].try_into().unwrap())
        };
        index_offsets.push(offset);
    }
    let mut pack_offsets: Vec<u64> = entries.iter().map(|e| e.offset).collect();
    index_offsets.sort_unstable();
    pack_offsets.sort_unstable();
    Ok(IndexAudit {
        object_count: fanout[255],
        pack_checksum_matches,
        offsets_match: index_offsets == pack_offsets,
        index_checksum_valid,
    })
}

/// Build small SHA-1 packfiles for tests and forensic examples. Entry payloads are zlib-compressed.
pub fn build_fixture(entries: &[FixtureEntry]) -> Vec<u8> {
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    let mut offsets = Vec::new();
    for entry in entries {
        offsets.push(pack.len() as u64);
        let type_bits = match entry.kind {
            FixtureKind::Commit => 1,
            FixtureKind::Tree => 2,
            FixtureKind::Blob => 3,
            FixtureKind::Tag => 4,
            FixtureKind::OfsDelta => 6,
            FixtureKind::RefDelta => 7,
        };
        let mut size = entry.data.len() as u64;
        let mut first = (type_bits << 4) | ((size & 0xf) as u8);
        size >>= 4;
        if size != 0 {
            first |= 0x80;
        }
        pack.push(first);
        while size != 0 {
            let mut b = (size & 0x7f) as u8;
            size >>= 7;
            if size != 0 {
                b |= 0x80;
            }
            pack.push(b);
        }
        match entry.kind {
            FixtureKind::RefDelta => pack.extend_from_slice(&entry.base_id.unwrap_or([0; 20])),
            FixtureKind::OfsDelta => {
                let base = entry
                    .base_offset
                    .unwrap_or(*offsets.last().expect("offset delta requires a prior entry"));
                let distance = pack.len() as u64 - base;
                let mut encoded = vec![(distance & 0x7f) as u8];
                let mut remaining = distance >> 7;
                while remaining != 0 {
                    encoded[0] |= 0x80;
                    encoded.insert(0, ((remaining - 1) & 0x7f) as u8);
                    remaining = (remaining - 1) >> 7;
                }
                pack.extend_from_slice(&encoded);
            }
            _ => {}
        }
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(&entry.data).unwrap();
        pack.extend_from_slice(&encoder.finish().unwrap());
    }
    let checksum = Sha1::digest(&pack);
    pack.extend_from_slice(&checksum);
    pack
}

#[derive(Debug, Clone, Copy)]
pub enum FixtureKind {
    Commit,
    Tree,
    Blob,
    Tag,
    OfsDelta,
    RefDelta,
}
pub struct FixtureEntry {
    pub kind: FixtureKind,
    pub data: Vec<u8>,
    pub base_offset: Option<u64>,
    pub base_id: Option<[u8; 20]>,
}
