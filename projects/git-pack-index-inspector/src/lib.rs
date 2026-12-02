use serde::Serialize;
use sha1::{Digest, Sha1};
use std::io::{Read, Seek, SeekFrom};

const MAGIC: [u8; 4] = [0xff, b't', b'O', b'c'];
const HASH_LEN: usize = 20;
const HEADER_LEN: usize = 8 + 256 * 4;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_index_bytes: u64,
    pub max_objects: u32,
    pub max_pack_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_index_bytes: 512 * 1024 * 1024,
            max_objects: 2_000_000,
            max_pack_bytes: 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct IndexSummary {
    pub version: u32,
    pub object_count: u32,
    pub pack_checksum: String,
    pub index_checksum: String,
    pub index_checksum_valid: bool,
    pub fanout_valid: bool,
    pub object_ids_sorted: bool,
    pub offsets_valid: bool,
    pub large_offset_count: usize,
    pub entries: Vec<ObjectEntry>,
    pub diagnostics: Vec<Diagnostic>,
    pub pack_header: Option<PackHeader>,
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub byte_offset: usize,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ObjectEntry {
    pub oid: String,
    pub crc32: u32,
    pub offset: u64,
}

#[derive(Debug, Serialize)]
pub struct PackHeader {
    pub version: u32,
    pub object_count: u32,
    pub header_matches_index: bool,
    pub object_ranges_valid: bool,
}

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

fn error<T>(offset: usize, message: impl AsRef<str>) -> Result<T, Error> {
    Err(Error(format!("byte offset {offset}: {}", message.as_ref())))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, Error> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or_else(|| Error(format!("byte offset {offset}: truncated 4-byte integer")))?;
    Ok(u32::from_be_bytes(
        bytes.try_into().expect("four-byte slice"),
    ))
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bounded_read<R: Read>(mut input: R, limit: u64) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    input
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| Error(format!("read input: {e}")))?;
    if data.len() as u64 > limit {
        return Err(Error(format!(
            "input exceeds configured byte limit {limit}"
        )));
    }
    Ok(data)
}

pub fn inspect<R: Read>(input: R, limits: Limits) -> Result<IndexSummary, Error> {
    let data = bounded_read(input, limits.max_index_bytes)?;
    inspect_bytes(&data, limits)
}

pub fn inspect_with_pack<I: Read, P: Read + Seek>(
    index: I,
    mut pack: P,
    limits: Limits,
) -> Result<IndexSummary, Error> {
    let mut summary = inspect(index, limits)?;
    let pack_bytes = pack
        .seek(SeekFrom::End(0))
        .map_err(|e| Error(format!("measure pack: {e}")))?;
    if pack_bytes > limits.max_pack_bytes {
        return Err(Error(format!(
            "pack exceeds configured byte limit {}",
            limits.max_pack_bytes
        )));
    }
    if pack_bytes < 12 {
        return error(0, "truncated pack header");
    }
    pack.seek(SeekFrom::Start(0))
        .map_err(|e| Error(format!("seek pack header: {e}")))?;
    let mut header = [0u8; 12];
    pack.read_exact(&mut header)
        .map_err(|e| Error(format!("truncated pack header: {e}")))?;
    if &header[..4] != b"PACK" {
        return error(0, "invalid pack signature");
    }
    let version = u32::from_be_bytes(header[4..8].try_into().expect("four-byte header"));
    let count = u32::from_be_bytes(header[8..12].try_into().expect("four-byte header"));
    let header_matches_index = (version == 2 || version == 3) && count == summary.object_count;
    let mut ranges: Vec<(u64, u32)> = summary
        .entries
        .iter()
        .map(|entry| (entry.offset, entry.crc32))
        .collect();
    ranges.sort_unstable_by_key(|range| range.0);
    let trailer_start = pack_bytes.saturating_sub(HASH_LEN as u64);
    let mut object_ranges_valid = pack_bytes >= 12 + HASH_LEN as u64;
    for (position, (start, expected_crc)) in ranges.iter().enumerate() {
        let end = ranges
            .get(position + 1)
            .map(|range| range.0)
            .unwrap_or(trailer_start);
        if *start < 12 || *start >= end || end > trailer_start {
            object_ranges_valid = false;
            break;
        }
        pack.seek(SeekFrom::Start(*start))
            .map_err(|e| Error(format!("seek object at {start}: {e}")))?;
        let mut remaining = end - start;
        let mut crc = crc32fast::Hasher::new();
        let mut buffer = [0u8; 64 * 1024];
        while remaining > 0 {
            let take = remaining.min(buffer.len() as u64) as usize;
            pack.read_exact(&mut buffer[..take])
                .map_err(|e| Error(format!("read object range at {start}: {e}")))?;
            crc.update(&buffer[..take]);
            remaining -= take as u64;
        }
        if crc.finalize() != *expected_crc {
            object_ranges_valid = false;
            break;
        }
    }
    summary.diagnostics.extend(
        (!header_matches_index).then(|| Diagnostic {
            byte_offset: 4,
            message: format!(
                "PACK header version {version} and object count {count} do not match a supported header for index count {}",
                summary.object_count
            ),
        }),
    );
    summary
        .diagnostics
        .extend((!object_ranges_valid).then(|| Diagnostic {
            byte_offset: 12,
            message: "pack object ranges or CRC32 values do not match index offsets".into(),
        }));
    summary.pack_header = Some(PackHeader {
        version,
        object_count: count,
        header_matches_index,
        object_ranges_valid,
    });
    Ok(summary)
}

fn inspect_bytes(data: &[u8], limits: Limits) -> Result<IndexSummary, Error> {
    if data.len() < HEADER_LEN + HASH_LEN * 2 {
        return error(data.len(), "truncated pack index v2 header or checksums");
    }
    if data[..4] != MAGIC {
        return error(0, "invalid pack index signature, expected v2 magic");
    }
    let version = read_u32(data, 4)?;
    if version != 2 {
        return error(4, format!("unsupported pack index version {version}"));
    }
    let mut fanout = [0u32; 256];
    let mut previous = 0;
    let mut fanout_valid = true;
    for (index, item) in fanout.iter_mut().enumerate() {
        let at = 8 + index * 4;
        *item = read_u32(data, at)?;
        if *item < previous {
            fanout_valid = false;
        }
        previous = *item;
    }
    let count = fanout[255];
    if count > limits.max_objects {
        return error(
            8 + 255 * 4,
            format!(
                "object count {count} exceeds configured limit {}",
                limits.max_objects
            ),
        );
    }
    let count_usize = count as usize;
    let oid_start = HEADER_LEN;
    let crc_start = oid_start
        .checked_add(
            count_usize
                .checked_mul(HASH_LEN)
                .ok_or_else(|| Error("object-id table size overflow".into()))?,
        )
        .ok_or_else(|| Error("object-id table offset overflow".into()))?;
    let offset_start = crc_start
        .checked_add(
            count_usize
                .checked_mul(4)
                .ok_or_else(|| Error("CRC table size overflow".into()))?,
        )
        .ok_or_else(|| Error("CRC table offset overflow".into()))?;
    let offset_end = offset_start
        .checked_add(
            count_usize
                .checked_mul(4)
                .ok_or_else(|| Error("offset table size overflow".into()))?,
        )
        .ok_or_else(|| Error("offset table end overflow".into()))?;
    if offset_end
        .checked_add(HASH_LEN * 2)
        .is_none_or(|end| end > data.len())
    {
        return error(offset_start, "truncated object ID, CRC, or offset table");
    }
    let large_count = (0..count_usize)
        .filter(|i| {
            read_u32(data, offset_start + i * 4).is_ok_and(|value| value & 0x8000_0000 != 0)
        })
        .count();
    let large_start = offset_end;
    let pack_hash_start = large_start
        .checked_add(
            large_count
                .checked_mul(8)
                .ok_or_else(|| Error("large-offset table size overflow".into()))?,
        )
        .ok_or_else(|| Error("large-offset table end overflow".into()))?;
    let index_hash_start = pack_hash_start + HASH_LEN;
    let expected_end = index_hash_start + HASH_LEN;
    if data.len() != expected_end {
        return error(
            data.len().min(expected_end),
            format!(
                "index length is {}, expected {expected_end} from tables",
                data.len()
            ),
        );
    }
    let mut ids_sorted = true;
    let mut previous_id: Option<&[u8]> = None;
    let mut entries = Vec::with_capacity(count_usize);
    let mut large_refs = vec![false; large_count];
    let mut offsets_valid = true;
    let mut diagnostics = Vec::new();
    for i in 0..count_usize {
        let oid_at = oid_start + i * HASH_LEN;
        let oid = &data[oid_at..oid_at + HASH_LEN];
        if previous_id.is_some_and(|prior| prior >= oid) {
            ids_sorted = false;
            diagnostics.push(Diagnostic {
                byte_offset: oid_at,
                message: "object IDs are not strictly increasing".into(),
            });
        }
        previous_id = Some(oid);
        let crc32 = read_u32(data, crc_start + i * 4)?;
        let raw = read_u32(data, offset_start + i * 4)?;
        let offset = if raw & 0x8000_0000 == 0 {
            u64::from(raw)
        } else {
            let slot = (raw & 0x7fff_ffff) as usize;
            if slot >= large_count {
                return error(
                    offset_start + i * 4,
                    format!("large-offset reference {slot} is out of range ({large_count} slots)"),
                );
            }
            if large_refs[slot] {
                offsets_valid = false;
                diagnostics.push(Diagnostic {
                    byte_offset: offset_start + i * 4,
                    message: format!("large-offset slot {slot} is referenced more than once"),
                });
            }
            large_refs[slot] = true;
            u64::from_be_bytes(
                data[large_start + slot * 8..large_start + slot * 8 + 8]
                    .try_into()
                    .expect("bounded large offset"),
            )
        };
        entries.push(ObjectEntry {
            oid: hex(oid),
            crc32,
            offset,
        });
    }
    if large_refs.iter().any(|used| !used) {
        offsets_valid = false;
        diagnostics.push(Diagnostic {
            byte_offset: large_start,
            message: "large-offset table contains an unreferenced slot".into(),
        });
    }
    let mut ordered_offsets: Vec<(u64, usize)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.offset, offset_start + index * 4))
        .collect();
    ordered_offsets.sort_unstable_by_key(|item| item.0);
    for pair in ordered_offsets.windows(2) {
        if pair[0].0 == pair[1].0 {
            offsets_valid = false;
            diagnostics.push(Diagnostic {
                byte_offset: pair[1].1,
                message: format!("duplicate pack offset {}", pair[1].0),
            });
        }
    }
    let mut fanout_counts = [0u32; 256];
    for entry in &entries {
        let first = u8::from_str_radix(&entry.oid[..2], 16).expect("hex object ID") as usize;
        fanout_counts[first] += 1;
    }
    let mut cumulative = 0u32;
    for (i, item) in fanout_counts.iter().enumerate() {
        cumulative += *item;
        if fanout[i] != cumulative {
            fanout_valid = false;
            diagnostics.push(Diagnostic {
                byte_offset: 8 + i * 4,
                message: format!(
                    "fanout value {} does not match cumulative object-ID count {cumulative}",
                    fanout[i]
                ),
            });
        }
    }
    for (index, pair) in fanout.windows(2).enumerate() {
        if pair[0] > pair[1] {
            diagnostics.push(Diagnostic {
                byte_offset: 8 + (index + 1) * 4,
                message: format!("fanout value {} decreases from {}", pair[1], pair[0]),
            });
            break;
        }
    }
    let pack_checksum = &data[pack_hash_start..index_hash_start];
    let expected_index_checksum = &data[index_hash_start..expected_end];
    let index_checksum_valid =
        Sha1::digest(&data[..index_hash_start]).as_slice() == expected_index_checksum;
    if !index_checksum_valid {
        diagnostics.push(Diagnostic {
            byte_offset: index_hash_start,
            message: "index SHA-1 checksum does not match table contents".into(),
        });
    }
    Ok(IndexSummary {
        version,
        object_count: count,
        pack_checksum: hex(pack_checksum),
        index_checksum: hex(expected_index_checksum),
        index_checksum_valid,
        fanout_valid,
        object_ids_sorted: ids_sorted,
        offsets_valid,
        large_offset_count: large_count,
        entries,
        diagnostics,
        pack_header: None,
    })
}

pub fn lookup<'a>(summary: &'a IndexSummary, oid: &str) -> Result<Option<&'a ObjectEntry>, Error> {
    if oid.len() != HASH_LEN * 2 || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error(
            "object ID must be exactly 40 hexadecimal characters".into(),
        ));
    }
    let normalized = oid.to_ascii_lowercase();
    Ok(summary.entries.iter().find(|entry| entry.oid == normalized))
}

pub fn validate_pack_checksum<R: Read + Seek>(
    pack: &mut R,
    expected: &str,
    max_bytes: u64,
) -> Result<bool, Error> {
    let length = pack
        .seek(SeekFrom::End(0))
        .map_err(|e| Error(format!("measure pack: {e}")))?;
    if length > max_bytes {
        return Err(Error(format!(
            "pack exceeds configured byte limit {max_bytes}"
        )));
    }
    if length < HASH_LEN as u64 {
        return error(0, "truncated pack checksum");
    }
    pack.seek(SeekFrom::Start(0))
        .map_err(|e| Error(format!("seek pack: {e}")))?;
    let mut hash = Sha1::new();
    let mut remaining = length - HASH_LEN as u64;
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        let take = remaining.min(buffer.len() as u64) as usize;
        pack.read_exact(&mut buffer[..take])
            .map_err(|e| Error(format!("read pack: {e}")))?;
        hash.update(&buffer[..take]);
        remaining -= take as u64;
    }
    let mut trailer = [0u8; HASH_LEN];
    pack.read_exact(&mut trailer)
        .map_err(|e| Error(format!("read pack checksum: {e}")))?;
    Ok(hex(&hash.finalize()) == expected && trailer.as_slice() == hex_bytes(expected)?.as_slice())
}

fn hex_bytes(value: &str) -> Result<Vec<u8>, Error> {
    if value.len() != HASH_LEN * 2 {
        return Err(Error("checksum must be 40 hexadecimal characters".into()));
    }
    (0..HASH_LEN)
        .map(|i| {
            u8::from_str_radix(&value[i * 2..i * 2 + 2], 16)
                .map_err(|_| Error("checksum contains non-hexadecimal characters".into()))
        })
        .collect()
}
