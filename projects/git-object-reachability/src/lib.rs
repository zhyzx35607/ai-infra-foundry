use flate2::read::ZlibDecoder;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_objects: usize,
    pub max_total_bytes: u64,
    pub max_object_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_objects: 2_000_000,
            max_total_bytes: 1 << 30,
            max_object_bytes: 256 << 20,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn err<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error(s.into()))
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
#[derive(Debug, Clone)]
pub struct Object {
    pub id: String,
    pub kind: String,
    pub data: Vec<u8>,
}

pub fn read_loose(path: &Path, expected_id: &str, limits: Limits) -> Result<Object, Error> {
    let file = fs::File::open(path).map_err(|e| Error(format!("open {}: {e}", path.display())))?;
    let decoder = ZlibDecoder::new(file);
    let mut raw = Vec::new();
    decoder
        .take(limits.max_object_bytes.saturating_add(128))
        .read_to_end(&mut raw)
        .map_err(|e| Error(format!("inflate {}: {e}", path.display())))?;
    if raw.len() as u64 > limits.max_object_bytes.saturating_add(127) {
        return err("object exceeds max_object_bytes");
    }
    let split = raw
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| Error("loose object lacks header terminator".into()))?;
    let header =
        std::str::from_utf8(&raw[..split]).map_err(|_| Error("invalid object header".into()))?;
    let mut fields = header.split(' ');
    let kind = fields.next().unwrap_or("").to_owned();
    let size: u64 = fields
        .next()
        .ok_or_else(|| Error("missing object size".into()))?
        .parse()
        .map_err(|_| Error("invalid object size".into()))?;
    if fields.next().is_some() || !["commit", "tree", "blob", "tag"].contains(&kind.as_str()) {
        return err("unsupported loose object header");
    }
    let data = raw.split_off(split + 1);
    if data.len() as u64 != size {
        return err("loose object size mismatch");
    }
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {size}\0").as_bytes());
    hash.update(&data);
    let id = hex(&hash.finalize());
    if id != expected_id {
        return err(format!("object hash mismatch for {expected_id}"));
    }
    Ok(Object { id, kind, data })
}

#[derive(Debug, Serialize)]
pub struct ObjectRecord {
    pub id: String,
    pub kind: Option<String>,
    pub classification: String,
    pub roots: Vec<String>,
    pub detail: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub roots: Vec<String>,
    pub objects: Vec<ObjectRecord>,
    pub pack_index_ids: Vec<String>,
}
fn edges(o: &Object) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    match o.kind.as_str() {
        "commit" => {
            let text = std::str::from_utf8(&o.data)
                .map_err(|_| Error("invalid commit encoding".into()))?;
            let mut tree_seen = false;
            for line in text.lines() {
                if line.is_empty() {
                    break;
                }
                if let Some(id) = line.strip_prefix("tree ") {
                    tree_seen = true;
                    out.push(id.to_owned());
                } else if let Some(id) = line.strip_prefix("parent ") {
                    out.push(id.to_owned());
                }
            }
            if !tree_seen {
                return err("commit has no tree header");
            }
        }
        "tag" => {
            let text =
                std::str::from_utf8(&o.data).map_err(|_| Error("invalid tag encoding".into()))?;
            let id = text
                .lines()
                .find_map(|l| l.strip_prefix("object "))
                .ok_or_else(|| Error("tag has no object header".into()))?;
            out.push(id.to_owned());
        }
        "tree" => {
            let bytes = &o.data;
            let mut i = 0;
            while i < bytes.len() {
                let sp = bytes[i..]
                    .iter()
                    .position(|b| *b == b' ')
                    .ok_or_else(|| Error("malformed tree mode".into()))?
                    + i;
                let nul = bytes[sp + 1..]
                    .iter()
                    .position(|b| *b == 0)
                    .ok_or_else(|| Error("malformed tree name".into()))?
                    + sp
                    + 1;
                let end = nul
                    .checked_add(21)
                    .ok_or_else(|| Error("tree length overflow".into()))?;
                if end > bytes.len() {
                    return err("truncated tree object id");
                }
                let mode = &bytes[i..sp];
                if mode == b"40000"
                    || mode == b"040000"
                    || mode == b"100644"
                    || mode == b"100755"
                    || mode == b"120000"
                    || mode == b"160000"
                {
                    out.push(hex(&bytes[nul + 1..end]));
                }
                i = end;
            }
        }
        _ => {}
    }
    for id in &out {
        if id.len() != 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return err(format!("invalid referenced object id {id}"));
        }
    }
    Ok(out)
}

pub fn inspect(
    objects_dir: &Path,
    roots: &[String],
    index_paths: &[PathBuf],
    limits: Limits,
) -> Result<Report, Error> {
    let mut stored = BTreeMap::<String, Object>::new();
    let mut total = 0u64;
    fn walk_files(dir: &Path, ids: &mut Vec<(String, PathBuf)>) -> Result<(), Error> {
        for e in fs::read_dir(dir).map_err(|x| Error(format!("read {}: {x}", dir.display())))? {
            let e = e.map_err(|x| Error(x.to_string()))?;
            let p = e.path();
            if p.is_dir() {
                let prefix = e.file_name().to_string_lossy().into_owned();
                for f in fs::read_dir(&p).map_err(|x| Error(x.to_string()))? {
                    let f = f.map_err(|x| Error(x.to_string()))?;
                    ids.push((
                        format!("{prefix}{}", f.file_name().to_string_lossy()),
                        f.path(),
                    ));
                }
            }
        }
        Ok(())
    }
    let mut candidates = Vec::new();
    walk_files(objects_dir, &mut candidates)?;
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, path) in candidates {
        if id.len() != 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if stored.len() >= limits.max_objects {
            return err("object limit exceeded: max_objects");
        }
        let obj = read_loose(
            &path,
            &id,
            Limits {
                max_object_bytes: limits.max_object_bytes,
                ..limits
            },
        )?;
        total = total
            .checked_add(obj.data.len() as u64)
            .ok_or_else(|| Error("byte count overflow".into()))?;
        if total > limits.max_total_bytes {
            return err("byte limit exceeded: max_total_bytes");
        }
        stored.insert(id, obj);
    }
    let mut pack_ids = BTreeSet::new();
    for path in index_paths {
        let b = fs::read(path).map_err(|e| Error(format!("read index {}: {e}", path.display())))?;
        pack_ids.extend(parse_index_ids(&b)?);
    }
    let mut roots_sorted = roots.to_vec();
    roots_sorted.sort();
    roots_sorted.dedup();
    let mut attributed = BTreeMap::<String, BTreeSet<String>>::new();
    let mut missing = BTreeMap::<String, BTreeSet<String>>::new();
    let mut unsupported = BTreeMap::<String, String>::new();
    let mut cycles = BTreeMap::<String, BTreeSet<String>>::new();
    for root in &roots_sorted {
        let mut stack = vec![(root.clone(), false)];
        let mut active = Vec::<String>::new();
        let mut active_set = BTreeSet::new();
        let mut done = BTreeSet::new();
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                active_set.remove(&id);
                if active.last() == Some(&id) {
                    active.pop();
                }
                done.insert(id);
                continue;
            }
            if active_set.contains(&id) {
                if let Some(start) = active.iter().position(|x| x == &id) {
                    for member in &active[start..] {
                        cycles
                            .entry(member.clone())
                            .or_default()
                            .insert(root.clone());
                    }
                }
                continue;
            }
            if done.contains(&id) {
                continue;
            }
            if active.len() + done.len() > limits.max_objects {
                return err("object limit exceeded: max_objects during traversal");
            }
            let Some(o) = stored.get(&id) else {
                missing.entry(id).or_default().insert(root.clone());
                continue;
            };
            attributed
                .entry(id.clone())
                .or_default()
                .insert(root.clone());
            active.push(id.clone());
            active_set.insert(id.clone());
            stack.push((id.clone(), true));
            match edges(o) {
                Ok(next) => {
                    for child in next.into_iter().rev() {
                        stack.push((child, false));
                    }
                }
                Err(e) => {
                    unsupported.insert(id, e.0);
                }
            }
        }
    }
    let mut records = Vec::new();
    for (id, o) in &stored {
        let roots = attributed
            .get(id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let (classification, detail) = if let Some(rs) = cycles.get(id) {
            (
                "cycle".to_owned(),
                Some(format!(
                    "cycle reachable from roots: {}",
                    rs.iter().cloned().collect::<Vec<_>>().join(",")
                )),
            )
        } else if unsupported.contains_key(id) {
            ("unsupported".to_owned(), unsupported.get(id).cloned())
        } else if attributed.contains_key(id) {
            ("reachable".into(), None)
        } else {
            ("unreachable".into(), None)
        };
        records.push(ObjectRecord {
            id: id.clone(),
            kind: Some(o.kind.clone()),
            classification,
            roots,
            detail,
        });
    }
    for (id, rs) in missing {
        records.push(ObjectRecord {
            id,
            kind: None,
            classification: "missing".into(),
            roots: rs.into_iter().collect(),
            detail: None,
        });
    }
    for id in pack_ids.difference(&stored.keys().cloned().collect()) {
        if !records.iter().any(|r| r.id == *id) {
            records.push(ObjectRecord {
                id: id.clone(),
                kind: None,
                classification: "unreachable".into(),
                roots: Vec::new(),
                detail: Some("present in pack index, object content unavailable".into()),
            });
        }
    }
    records.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Report {
        roots: roots_sorted,
        objects: records,
        pack_index_ids: pack_ids.into_iter().collect(),
    })
}

pub fn parse_index_ids(data: &[u8]) -> Result<Vec<String>, Error> {
    if data.len() < 8 + 1024 + 40 || data[..4] != [0xff, b't', b'O', b'c'] {
        return err("invalid or truncated pack index v2");
    }
    if u32::from_be_bytes(data[4..8].try_into().unwrap()) != 2 {
        return err("unsupported pack index version");
    }
    let mut fan = [0u32; 256];
    for (i, v) in fan.iter_mut().enumerate() {
        *v = u32::from_be_bytes(data[8 + i * 4..12 + i * 4].try_into().unwrap());
    }
    if fan.windows(2).any(|w| w[0] > w[1]) {
        return err("invalid pack index fanout");
    }
    let n = fan[255] as usize;
    let names_end = 1032usize
        .checked_add(
            n.checked_mul(20)
                .ok_or_else(|| Error("index size overflow".into()))?,
        )
        .ok_or_else(|| Error("index size overflow".into()))?;
    let crc_end = names_end
        .checked_add(
            n.checked_mul(4)
                .ok_or_else(|| Error("index size overflow".into()))?,
        )
        .ok_or_else(|| Error("index size overflow".into()))?;
    let offsets_end = crc_end
        .checked_add(
            n.checked_mul(4)
                .ok_or_else(|| Error("index size overflow".into()))?,
        )
        .ok_or_else(|| Error("index size overflow".into()))?;
    if offsets_end + 40 > data.len() {
        return err("truncated pack index tables");
    }
    let large_count = (data.len() - 40 - offsets_end) / 8;
    if offsets_end + large_count * 8 + 40 != data.len() {
        return err("invalid pack index table length");
    }
    let names = &data[1032..names_end];
    let (name_slots, _) = names.as_chunks::<20>();
    let ids = name_slots.iter().map(|slot| hex(slot)).collect::<Vec<_>>();
    if ids.windows(2).any(|w| w[0] > w[1]) {
        return err("unsorted pack index object ids");
    }
    for (i, id) in name_slots.iter().enumerate() {
        let bucket = id[0] as usize;
        if fan[bucket] <= i as u32 || (bucket > 0 && fan[bucket - 1] > i as u32) {
            return err("pack index fanout disagrees with object ids");
        }
    }
    let checksum_at = data.len() - 20;
    let calculated = Sha1::digest(&data[..checksum_at]);
    if calculated.as_slice() != &data[checksum_at..] {
        return err("pack index checksum mismatch");
    }
    let mut seen_large = BTreeSet::new();
    let (offset_slots, _) = data[crc_end..offsets_end].as_chunks::<4>();
    for slot in offset_slots {
        let off = u32::from_be_bytes(*slot);
        if off & 0x8000_0000 != 0 {
            let ix = (off & 0x7fff_ffff) as usize;
            if ix >= large_count || !seen_large.insert(ix) {
                return err("invalid pack index large-offset reference");
            }
        }
    }
    if seen_large.len() != large_count {
        return err("unreferenced pack index large offset");
    }
    Ok(ids)
}
