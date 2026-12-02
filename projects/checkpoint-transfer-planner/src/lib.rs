//! Bounded, streaming checkpoint manifests and transfer analysis.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const MANIFEST_VERSION: u32 = 1;
pub const MAX_CHUNK_SIZE: u64 = 64 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: u32,
    pub chunk_size: u64,
    pub files: Vec<FileEntry>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub chunks: Vec<Chunk>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Chunk {
    pub offset: u64,
    pub length: u64,
    pub sha256: String,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_files: usize,
    pub max_manifest_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: 100_000,
            max_manifest_bytes: 256 * 1024 * 1024,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChunkResult {
    pub path: String,
    pub offset: u64,
    pub length: u64,
    pub status: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileResult {
    pub path: String,
    pub status: String,
    pub chunks: Vec<ChunkResult>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Summary {
    pub missing: u64,
    pub reusable: u64,
    pub changed: u64,
    pub corrupt: u64,
    pub bytes_to_transfer: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Analysis {
    pub summary: Summary,
    pub files: Vec<FileResult>,
}

pub fn normalize_path(path: &Path) -> Result<String, String> {
    if path.to_string_lossy().contains('\\') {
        return Err(format!(
            "backslash is not allowed in normalized path: {}",
            path.display()
        ));
    }
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => {
                let x = s.to_str().ok_or("path is not valid UTF-8")?;
                if x.is_empty() {
                    continue;
                }
                out.push(x)
            }
            Component::CurDir => {}
            _ => return Err(format!("unsafe or non-relative path: {}", path.display())),
        }
    }
    if out.is_empty() {
        return Err("empty path".into());
    }
    Ok(out.join("/"))
}
pub fn build_manifest(root: &Path, chunk_size: u64, limits: Limits) -> Result<Manifest, String> {
    if chunk_size == 0 {
        return Err("chunk size must be positive".into());
    }
    if chunk_size > MAX_CHUNK_SIZE {
        return Err(format!("chunk size exceeds {MAX_CHUNK_SIZE} byte limit"));
    }
    let mut paths = Vec::new();
    walk(root, root, &mut paths, limits.max_files)?;
    paths.sort();
    let mut files = Vec::with_capacity(paths.len());
    let mut encoded_bytes = 0u64;
    for (rel, full) in paths {
        let mut f = File::open(&full).map_err(|e| format!("{}: {e}", rel))?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        let mut chunks = Vec::new();
        let mut offset = 0u64;
        loop {
            let cap = usize::try_from(chunk_size.min(usize::MAX as u64))
                .map_err(|_| "chunk size too large")?;
            let mut buf = vec![0; cap];
            let mut used = 0;
            while used < cap {
                let n = f
                    .read(&mut buf[used..])
                    .map_err(|e| format!("{rel}: {e}"))?;
                if n == 0 {
                    break;
                }
                used += n;
            }
            if used == 0 {
                break;
            }
            buf.truncate(used);
            chunks.push(Chunk {
                offset,
                length: used as u64,
                sha256: hex::encode(Sha256::digest(&buf)),
            });
            offset += used as u64;
        }
        if offset != size {
            return Err(format!("{rel}: file changed while being read"));
        }
        encoded_bytes = encoded_bytes
            .saturating_add(rel.len() as u64)
            .saturating_add((chunks.len() as u64).saturating_mul(110))
            .saturating_add(64);
        if encoded_bytes > limits.max_manifest_bytes {
            return Err("manifest size limit exceeded".into());
        }
        files.push(FileEntry {
            path: rel,
            size,
            chunks,
        });
    }
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        chunk_size,
        files,
    };
    if serde_json::to_vec(&manifest)
        .map_err(|e| e.to_string())?
        .len() as u64
        > limits.max_manifest_bytes
    {
        return Err("manifest size limit exceeded".into());
    }
    Ok(manifest)
}
fn walk(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
    max: usize,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| e.to_string())?;
        let p = ent.path();
        let ty = ent.file_type().map_err(|e| e.to_string())?;
        if ty.is_symlink() {
            return Err(format!("symlink not allowed: {}", p.display()));
        }
        if ty.is_dir() {
            walk(root, &p, out, max)?
        } else if ty.is_file() {
            let rel = normalize_path(p.strip_prefix(root).map_err(|e| e.to_string())?)?;
            out.push((rel, p));
            if out.len() > max {
                return Err("file count limit exceeded".into());
            }
        }
    }
    Ok(())
}

pub fn validate_manifest(m: &Manifest) -> Result<(), String> {
    if m.version != MANIFEST_VERSION {
        return Err(format!("unsupported manifest version {}", m.version));
    }
    if m.chunk_size == 0 {
        return Err("chunk size must be positive".into());
    }
    if m.chunk_size > MAX_CHUNK_SIZE {
        return Err(format!("chunk size exceeds {MAX_CHUNK_SIZE} byte limit"));
    }
    let mut prev = "";
    for f in &m.files {
        let p = normalize_path(Path::new(&f.path))?;
        if p != f.path || (!prev.is_empty() && prev >= f.path.as_str()) {
            return Err("manifest paths must be normalized, unique, and sorted".into());
        }
        prev = &f.path;
        let mut off = 0;
        for c in &f.chunks {
            if c.offset != off
                || c.length == 0
                || c.length > m.chunk_size
                || c.sha256.len() != 64
                || !c.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(format!("invalid chunk layout for {}", f.path));
            }
            off = off.checked_add(c.length).ok_or("chunk offset overflow")?;
        }
        if off != f.size {
            return Err(format!(
                "chunk lengths do not match file size for {}",
                f.path
            ));
        }
    }
    Ok(())
}
pub fn plan(source: &Manifest, destination: &Manifest) -> Result<Analysis, String> {
    validate_manifest(source)?;
    validate_manifest(destination)?;
    let dest: std::collections::BTreeMap<_, _> = destination
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut analysis = Analysis {
        summary: Summary::default(),
        files: Vec::new(),
    };
    for f in &source.files {
        let df = dest.get(f.path.as_str());
        let mut fr = FileResult {
            path: f.path.clone(),
            status: "complete".into(),
            chunks: Vec::new(),
        };
        for c in &f.chunks {
            let matching = df.and_then(|x| {
                x.chunks
                    .iter()
                    .find(|y| y.offset == c.offset && y.length == c.length)
            });
            let status = match matching {
                None => "missing",
                Some(x) if x.sha256 == c.sha256 => "reusable",
                Some(_) => "changed",
            };
            count(&mut analysis.summary, status, c.length);
            fr.chunks.push(ChunkResult {
                path: f.path.clone(),
                offset: c.offset,
                length: c.length,
                status: status.into(),
            });
        }
        fr.status = if fr.chunks.iter().all(|c| c.status == "reusable") {
            "reusable".into()
        } else {
            "transfer".into()
        };
        analysis.files.push(fr);
    }
    Ok(analysis)
}
fn count(s: &mut Summary, status: &str, n: u64) {
    match status {
        "missing" => {
            s.missing += 1;
            s.bytes_to_transfer += n
        }
        "reusable" => s.reusable += 1,
        "changed" => {
            s.changed += 1;
            s.bytes_to_transfer += n
        }
        "corrupt" => {
            s.corrupt += 1;
            s.bytes_to_transfer += n
        }
        _ => {}
    }
}
pub fn verify(manifest: &Manifest, root: &Path) -> Result<Analysis, String> {
    validate_manifest(manifest)?;
    let mut a = Analysis {
        summary: Summary::default(),
        files: Vec::new(),
    };
    for f in &manifest.files {
        let full = root.join(&f.path);
        let mut fr = FileResult {
            path: f.path.clone(),
            status: "valid".into(),
            chunks: Vec::new(),
        };
        match File::open(&full) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fr.status = "missing".into();
                for c in &f.chunks {
                    count(&mut a.summary, "missing", c.length);
                    fr.chunks.push(result(f, c, "missing"));
                }
            }
            Err(e) => return Err(format!("{}: {e}", f.path)),
            Ok(mut file) => {
                for c in &f.chunks {
                    let mut buf =
                        vec![0; usize::try_from(c.length).map_err(|_| "chunk too large")?];
                    let mut got = 0;
                    while got < buf.len() {
                        let n = file
                            .read(&mut buf[got..])
                            .map_err(|e| format!("{}: {e}", f.path))?;
                        if n == 0 {
                            break;
                        }
                        got += n;
                    }
                    let status = if got < buf.len() {
                        if got == 0 {
                            "missing"
                        } else {
                            "corrupt"
                        }
                    } else if hex::encode(Sha256::digest(&buf)) != c.sha256 {
                        "corrupt"
                    } else {
                        "reusable"
                    };
                    count(&mut a.summary, status, c.length);
                    fr.chunks.push(result(f, c, status));
                    if status != "reusable" {
                        fr.status = if status == "missing" {
                            "missing".into()
                        } else {
                            "corrupt".into()
                        };
                    }
                }
                let actual = file.metadata().map_err(|e| e.to_string())?.len();
                if actual != f.size && fr.status == "valid" {
                    fr.status = "corrupt".into();
                    if let Some(last) = fr.chunks.last_mut() {
                        last.status = "corrupt".into();
                        count(&mut a.summary, "corrupt", last.length);
                        a.summary.reusable = a.summary.reusable.saturating_sub(1);
                    }
                }
            }
        }
        a.files.push(fr);
    }
    Ok(a)
}
fn result(f: &FileEntry, c: &Chunk, status: &str) -> ChunkResult {
    ChunkResult {
        path: f.path.clone(),
        offset: c.offset,
        length: c.length,
        status: status.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp_root(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "checkpoint-transfer-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn manifests_are_streamed_and_corruption_is_localized() {
        let tmp = temp_root("corrupt");
        let src = tmp.join("src");
        let dst = tmp.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("weights.bin"), b"abcdefghij").unwrap();
        fs::write(dst.join("weights.bin"), b"abcdXfgh").unwrap();
        let m = build_manifest(&src, 4, Limits::default()).unwrap();
        assert_eq!(m.files[0].chunks.len(), 3);
        let a = verify(&m, &dst).unwrap();
        assert_eq!(a.summary.corrupt, 1);
        assert_eq!(a.summary.missing, 1);
        assert_eq!(a.files[0].chunks[1].status, "corrupt");
        assert_eq!(a.files[0].chunks[2].status, "missing");
        fs::remove_dir_all(tmp).unwrap();
    }
    #[test]
    fn missing_file_and_limits_are_reported() {
        let tmp = temp_root("missing");
        let src = tmp.join("src");
        let dst = tmp.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("x"), b"hello").unwrap();
        let m = build_manifest(&src, 2, Limits::default()).unwrap();
        assert_eq!(verify(&m, &dst).unwrap().summary.missing, 3);
        assert!(build_manifest(
            &src,
            2,
            Limits {
                max_files: 0,
                max_manifest_bytes: 9999
            }
        )
        .is_err());
        assert!(build_manifest(
            &src,
            2,
            Limits {
                max_files: 9,
                max_manifest_bytes: 1
            }
        )
        .is_err());
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn plan_counts_reusable_and_changed_chunks() {
        let tmp = temp_root("plan");
        let source = tmp.join("source");
        let destination = tmp.join("destination");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("weights.bin"), b"abcdefgh").unwrap();
        fs::write(destination.join("weights.bin"), b"abcdXfgh").unwrap();
        let source_manifest = build_manifest(&source, 4, Limits::default()).unwrap();
        let destination_manifest = build_manifest(&destination, 4, Limits::default()).unwrap();
        let result = plan(&source_manifest, &destination_manifest).unwrap();
        assert_eq!(result.summary.reusable, 1);
        assert_eq!(result.summary.changed, 1);
        assert_eq!(result.summary.bytes_to_transfer, 4);
        fs::remove_dir_all(tmp).unwrap();
    }
}
