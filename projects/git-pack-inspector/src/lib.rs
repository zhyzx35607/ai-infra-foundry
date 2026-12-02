use flate2::{Decompress, FlushDecompress, Status};
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::io::Read;

const PACK_MAGIC: &[u8; 4] = b"PACK";
const SHA1_LEN: usize = 20;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_pack_bytes: u64,
    pub max_objects: u32,
    pub max_object_size: u64,
    pub max_total_inflated: u64,
    pub max_delta_depth: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pack_bytes: 512 * 1024 * 1024,
            max_objects: 2_000_000,
            max_object_size: 256 * 1024 * 1024,
            max_total_inflated: 1024 * 1024 * 1024,
            max_delta_depth: 50,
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
    pub delta_diagnostics: Vec<String>,
    pub index: Option<IndexAudit>,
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
    pub object_id: Option<String>,
    pub base_index: Option<usize>,
    pub chain_depth: Option<u32>,
    pub reconstruction_work: Option<u64>,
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
    let mut payloads = Vec::with_capacity(object_count as usize);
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
        let object_type = match kind {
            1 => "commit",
            2 => "tree",
            3 => "blob",
            4 => "tag",
            6 => "ofs_delta",
            _ => "ref_delta",
        }
        .to_string();
        let mut payload = Vec::with_capacity(produced.min(usize::MAX as u64) as usize);
        // The bounded parser above deliberately discards inflated bytes. Re-inflate this one stream
        // below from its known compressed range for object-id and delta reconstruction work.
        let stream_start = cursor - consumed;
        let mut decoder = flate2::read::ZlibDecoder::new(&bytes[stream_start..cursor]);
        decoder
            .read_to_end(&mut payload)
            .map_err(|e| Error(format!("inflate object payload: {e}")))?;
        payloads.push(payload);
        entries.push(Entry {
            offset,
            object_type,
            declared_size: size,
            compressed_size: consumed as u64,
            reference,
            base_offset,
            boundary_valid: true,
            object_id: None,
            base_index: None,
            chain_depth: None,
            reconstruction_work: None,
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
    let indexed_ids = match (index, index_audit.as_ref()) {
        (Some(data), Some(audit))
            if audit.pack_checksum_matches && audit.offsets_match && audit.index_checksum_valid =>
        {
            index_object_ids(data, object_count, &entries)?
        }
        _ => Vec::new(),
    };
    let (delta_diagnostics, ids) = analyze_deltas(
        &mut entries,
        &payloads,
        limits.max_object_size,
        limits.max_delta_depth,
        limits.max_total_inflated,
        &indexed_ids,
    )?;
    for (entry, id) in entries.iter_mut().zip(ids) {
        entry.object_id = id.map(|value| hex(&value));
    }
    Ok(Audit {
        version,
        object_count,
        pack_checksum: hex(&pack_checksum),
        pack_checksum_valid: checksum_valid,
        entries,
        delta_diagnostics,
        index: index_audit,
    })
}

fn git_object_id(kind: &str, data: &[u8]) -> [u8; SHA1_LEN] {
    let header = format!("{kind} {}\0", data.len());
    let mut hash = Sha1::new();
    hash.update(header.as_bytes());
    hash.update(data);
    hash.finalize().into()
}

fn read_delta_varint(delta: &[u8], cursor: &mut usize) -> Result<u64, Error> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *delta
            .get(*cursor)
            .ok_or_else(|| Error("truncated delta size".into()))?;
        *cursor += 1;
        if shift >= 64 || u64::from(byte & 0x7f) > (u64::MAX >> shift) {
            return fail("delta size overflow");
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

fn apply_delta(base: &[u8], delta: &[u8], limit: u64) -> Result<Vec<u8>, Error> {
    let mut cursor = 0;
    let base_size = read_delta_varint(delta, &mut cursor)?;
    let result_size = read_delta_varint(delta, &mut cursor)?;
    if base_size != base.len() as u64 {
        return fail("delta base size mismatch");
    }
    if result_size > limit {
        return fail("reconstructed object exceeds max_object_size");
    }
    let mut result = Vec::with_capacity(result_size as usize);
    while cursor < delta.len() {
        let opcode = delta[cursor];
        cursor += 1;
        if opcode & 0x80 != 0 {
            let mut offset = 0usize;
            let mut size = 0usize;
            for byte in 0..4 {
                if opcode & (1 << byte) != 0 {
                    offset |= usize::from(
                        *delta
                            .get(cursor)
                            .ok_or_else(|| Error("truncated delta copy offset".into()))?,
                    ) << (byte * 8);
                    cursor += 1;
                }
            }
            for byte in 0..3 {
                if opcode & (1 << (byte + 4)) != 0 {
                    size |= usize::from(
                        *delta
                            .get(cursor)
                            .ok_or_else(|| Error("truncated delta copy size".into()))?,
                    ) << (byte * 8);
                    cursor += 1;
                }
            }
            if size == 0 {
                size = 0x10000;
            }
            let end = offset
                .checked_add(size)
                .ok_or_else(|| Error("delta copy range overflow".into()))?;
            let chunk = base
                .get(offset..end)
                .ok_or_else(|| Error("delta copy range exceeds base".into()))?;
            if result.len().saturating_add(chunk.len()) as u64 > result_size
                || result.len().saturating_add(chunk.len()) as u64 > limit
            {
                return fail("delta reconstruction exceeds size limit");
            }
            result.extend_from_slice(chunk);
        } else if opcode != 0 {
            let end = cursor
                .checked_add(usize::from(opcode))
                .ok_or_else(|| Error("delta insert range overflow".into()))?;
            let chunk = delta
                .get(cursor..end)
                .ok_or_else(|| Error("truncated delta insert".into()))?;
            if result.len().saturating_add(chunk.len()) as u64 > result_size
                || result.len().saturating_add(chunk.len()) as u64 > limit
            {
                return fail("delta reconstruction exceeds size limit");
            }
            result.extend_from_slice(chunk);
            cursor = end;
        } else {
            return fail("invalid zero delta opcode");
        }
        if result.len() as u64 > result_size {
            return fail("delta reconstruction exceeds declared result size");
        }
    }
    if result.len() as u64 != result_size {
        return fail("delta reconstruction size mismatch");
    }
    Ok(result)
}

type DeltaAnalysis = (Vec<String>, Vec<Option<[u8; SHA1_LEN]>>);

fn index_object_ids(
    data: &[u8],
    count: u32,
    entries: &[Entry],
) -> Result<Vec<(String, usize)>, Error> {
    let n = count as usize;
    let ids_start = 8 + 1024;
    let offsets_start = ids_start + n * (SHA1_LEN + 4);
    let offsets_end = offsets_start + n * 4;
    let large_count = data[offsets_start..offsets_end]
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|raw| u32::from_be_bytes(**raw) & 0x8000_0000 != 0)
        .count();
    let offsets_by_value: HashMap<u64, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, entry)| (entry.offset, i))
        .collect();
    let mut indexed = Vec::with_capacity(n);
    for slot in 0..n {
        let id = hex(&data[ids_start + slot * SHA1_LEN..ids_start + (slot + 1) * SHA1_LEN]);
        let raw = u32::from_be_bytes(
            data[offsets_start + slot * 4..offsets_start + (slot + 1) * 4]
                .try_into()
                .unwrap(),
        );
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
        if let Some(&entry_index) = offsets_by_value.get(&offset) {
            indexed.push((id, entry_index));
        }
    }
    Ok(indexed)
}

fn analyze_deltas(
    entries: &mut [Entry],
    payloads: &[Vec<u8>],
    max_size: u64,
    max_depth: u32,
    max_reconstructed: u64,
    indexed_ids: &[(String, usize)],
) -> Result<DeltaAnalysis, Error> {
    let mut diagnostics = Vec::new();
    let mut ids = vec![None; entries.len()];
    let mut resolved_kind = vec![None; entries.len()];
    let mut reconstructed: Vec<Option<Vec<u8>>> = (0..entries.len()).map(|_| None).collect();
    let mut reconstructed_total = 0u64;
    let mut object_index: HashMap<String, usize> = indexed_ids.iter().cloned().collect();
    let offsets: HashMap<u64, usize> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.offset, index))
        .collect();
    for i in 0..entries.len() {
        if let Some(kind) = match entries[i].object_type.as_str() {
            "commit" => Some("commit"),
            "tree" => Some("tree"),
            "blob" => Some("blob"),
            "tag" => Some("tag"),
            _ => None,
        } {
            let id = git_object_id(kind, &payloads[i]);
            object_index.insert(hex(&id), i);
            ids[i] = Some(id);
            resolved_kind[i] = Some(kind.to_string());
            entries[i].chain_depth = Some(0);
            entries[i].reconstruction_work = Some(payloads[i].len() as u64);
        }
    }
    for entry in entries.iter_mut() {
        let base = if let Some(offset) = entry.base_offset {
            offsets.get(&offset).copied()
        } else if let Some(reference) = entry.reference.as_deref() {
            object_index.get(reference).copied()
        } else {
            None
        };
        if entry.base_offset.is_some() || entry.reference.is_some() {
            entry.base_index = base;
        }
    }
    // REF_DELTA IDs may identify a delta later in the pack. Resolve newly available IDs
    // as each delta is reconstructed during the traversal below.
    for _ in 0..entries.len() {
        let mut progress = false;
        for entry in entries.iter_mut() {
            if entry.base_index.is_none() {
                if let Some(index) = entry
                    .reference
                    .as_deref()
                    .and_then(|id| object_index.get(id))
                {
                    entry.base_index = Some(*index);
                }
            }
        }
        for index in 0..entries.len() {
            if entries[index].chain_depth.is_some() {
                continue;
            }
            let Some(base) = entries[index].base_index else {
                continue;
            };
            let (Some(depth), Some(work), Some(kind)) = (
                entries[base].chain_depth,
                entries[base].reconstruction_work,
                resolved_kind[base].clone(),
            ) else {
                continue;
            };
            let base_data = reconstructed[base].as_deref().unwrap_or(&payloads[base]);
            let reconstructed_data = apply_delta(base_data, &payloads[index], max_size)?;
            reconstructed_total = reconstructed_total
                .checked_add(reconstructed_data.len() as u64)
                .ok_or_else(|| Error("total reconstructed bytes overflow".into()))?;
            if reconstructed_total > max_reconstructed {
                return fail("reconstructed bytes exceed max_total_inflated");
            }
            let next_depth = depth.saturating_add(1);
            if next_depth > max_depth {
                diagnostics.push(format!(
                    "entry {index} exceeds maximum delta depth {max_depth}"
                ));
                continue;
            }
            entries[index].chain_depth = Some(next_depth);
            entries[index].reconstruction_work =
                Some(work.saturating_add(reconstructed_data.len() as u64));
            let id = git_object_id(&kind, &reconstructed_data);
            reconstructed[index] = Some(reconstructed_data);
            ids[index] = Some(id);
            resolved_kind[index] = Some(kind);
            object_index.insert(hex(&id), index);
            progress = true;
        }
        if !progress {
            break;
        }
    }
    let cycle_nodes = delta_cycle_nodes(
        &entries
            .iter()
            .map(|entry| entry.base_index)
            .collect::<Vec<_>>(),
    );
    for (index, entry) in entries.iter().enumerate() {
        if (entry.base_offset.is_some() || entry.reference.is_some())
            && entry.chain_depth.is_none()
            && !diagnostics
                .iter()
                .any(|d| d.contains(&format!("entry {index}")))
        {
            diagnostics.push(if cycle_nodes[index] {
                format!("delta cycle includes entry {index}")
            } else if entry.base_index.is_none() {
                format!("entry {index} has missing delta base")
            } else {
                format!("delta cycle or unavailable base includes entry {index}")
            });
        }
    }
    Ok((diagnostics, ids))
}

fn delta_cycle_nodes(bases: &[Option<usize>]) -> Vec<bool> {
    let mut cycles = vec![false; bases.len()];
    let mut state = vec![0u8; bases.len()];
    let mut positions = vec![usize::MAX; bases.len()];
    for start in 0..bases.len() {
        let mut path = Vec::new();
        let mut node = start;
        while state[node] != 2 {
            if state[node] == 1 {
                let cycle_start = positions[node];
                for &cycle_node in &path[cycle_start..] {
                    cycles[cycle_node] = true;
                }
                break;
            }
            state[node] = 1;
            positions[node] = path.len();
            path.push(node);
            let Some(base) = bases[node] else { break };
            if base >= bases.len() {
                break;
            }
            node = base;
        }
        for node in path {
            state[node] = 2;
        }
    }
    cycles
}

#[cfg(test)]
mod graph_tests {
    use super::delta_cycle_nodes;

    #[test]
    fn detects_cycle_members_without_marking_inbound_nodes() {
        assert_eq!(
            delta_cycle_nodes(&[Some(1), Some(2), Some(1), None]),
            [false, true, true, false]
        );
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
                let current_offset = *offsets.last().expect("offset delta requires a prior entry");
                let base = entry
                    .base_offset
                    .unwrap_or_else(|| offsets[offsets.len() - 2]);
                let distance = current_offset - base;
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
