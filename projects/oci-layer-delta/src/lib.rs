use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Descriptor {
    digest: String,
    size: u64,
    #[serde(rename = "mediaType", default)]
    media_type: String,
    #[serde(default)]
    platform: Option<Platform>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Platform {
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub variant: Option<String>,
}
#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    config: Option<Descriptor>,
    layers: Vec<Descriptor>,
}
#[derive(Deserialize)]
struct ImageConfig {
    rootfs: RootFs,
    #[serde(default)]
    history: Vec<History>,
}
#[derive(Deserialize)]
struct RootFs {
    #[serde(rename = "type")]
    kind: String,
    diff_ids: Vec<String>,
}
#[derive(Deserialize)]
struct History {
    #[serde(default)]
    empty_layer: bool,
}
#[derive(Serialize)]
pub struct FileRecord {
    pub path: String,
    pub digest: String,
    pub size: u64,
}
#[derive(Serialize)]
pub struct Change {
    pub path: String,
    pub kind: String,
    pub base_digest: Option<String>,
    pub target_digest: Option<String>,
    pub target_size: Option<u64>,
}
#[derive(Serialize)]
pub struct Report {
    pub platform: Platform,
    pub base_manifest_digest: String,
    pub target_manifest_digest: String,
    pub base_layer_bytes: u64,
    pub target_layer_bytes: u64,
    pub base_unpacked_bytes: u64,
    pub target_unpacked_bytes: u64,
    pub unpacked_size_delta_bytes: i64,
    pub reused_layer_bytes: u64,
    pub estimated_transfer_bytes: u64,
    pub deduplication_ratio: f64,
    pub reusable_layers: Vec<String>,
    pub files: Vec<Change>,
    pub reuse_plan: Vec<String>,
}

fn hash_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}
fn read_verified(layout: &Path, d: &Descriptor) -> Result<Vec<u8>, Error> {
    let (alg, expected) = d
        .digest
        .split_once(':')
        .ok_or_else(|| Error::Invalid(format!("invalid digest {}", d.digest)))?;
    if alg != "sha256" || expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Invalid(format!(
            "unsupported or malformed digest {}",
            d.digest
        )));
    }
    let path = layout.join("blobs").join(alg).join(expected);
    let bytes = std::fs::read(path)?;
    if bytes.len() as u64 != d.size {
        return Err(Error::Invalid(format!(
            "size mismatch for {}: descriptor {}, actual {}",
            d.digest,
            d.size,
            bytes.len()
        )));
    }
    let actual = hash_bytes(&bytes);
    if actual != d.digest {
        return Err(Error::Invalid(format!(
            "digest mismatch: expected {}, got {}",
            d.digest, actual
        )));
    }
    Ok(bytes)
}
fn blob_path(layout: &Path, d: &Descriptor) -> Result<PathBuf, Error> {
    let (alg, expected) = d
        .digest
        .split_once(':')
        .ok_or_else(|| Error::Invalid(format!("invalid digest {}", d.digest)))?;
    if alg != "sha256" || expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Invalid(format!(
            "unsupported or malformed digest {}",
            d.digest
        )));
    }
    Ok(layout.join("blobs").join(alg).join(expected))
}
fn verify_stream(layout: &Path, d: &Descriptor) -> Result<PathBuf, Error> {
    let path = blob_path(layout, d)?;
    let mut file = File::open(&path)?;
    if file.metadata()?.len() != d.size {
        return Err(Error::Invalid(format!("size mismatch for {}", d.digest)));
    }
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let actual = format!("sha256:{}", hex::encode(h.finalize()));
    if actual != d.digest {
        return Err(Error::Invalid(format!(
            "digest mismatch: expected {}, got {}",
            d.digest, actual
        )));
    }
    Ok(path)
}
fn selected_manifest(layout: &Path, selector: &str) -> Result<(Descriptor, Platform), Error> {
    let raw = std::fs::read(layout.join("index.json"))?;
    let root: serde_json::Value = serde_json::from_slice(&raw)?;
    let mut entries: Vec<Descriptor> = if let Some(m) = root.get("manifests") {
        serde_json::from_value(m.clone())?
    } else {
        vec![serde_json::from_value(root)?]
    };
    if entries.is_empty() {
        return Err(Error::Invalid("OCI index contains no manifests".into()));
    }
    let mut selected = None;
    if selector == "auto" {
        if entries.len() == 1 {
            selected = entries.pop().map(|d| {
                (
                    d,
                    Platform {
                        os: "unknown".into(),
                        architecture: "unknown".into(),
                        variant: None,
                    },
                )
            });
        } else {
            return Err(Error::Invalid(
                "platform required for a multi-manifest index".into(),
            ));
        }
    } else {
        let mut parts = selector.split('/');
        let os = parts.next().unwrap_or("");
        let arch = parts.next().unwrap_or("");
        let variant = parts.next();
        if parts.next().is_some() {
            return Err(Error::Invalid(
                "platform must be os/architecture[/variant]".into(),
            ));
        }
        for d in entries {
            if let Some(p) = d.platform.clone() {
                if p.os == os
                    && p.architecture == arch
                    && (variant.is_none() || p.variant.as_deref() == variant)
                {
                    if selected.is_some() {
                        return Err(Error::Invalid(format!("ambiguous platform {selector}")));
                    }
                    selected = Some((d, p));
                }
            }
        }
    }
    let (desc, platform) =
        selected.ok_or_else(|| Error::Invalid(format!("platform {selector} not found")))?;
    // Validate manifest descriptor before returning it.
    let _ = read_verified(layout, &desc)?;
    Ok((desc, platform))
}
fn normalize(path: &Path) -> Result<String, Error> {
    let mut pieces = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => pieces.push(s.to_string_lossy().into_owned()),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(Error::Invalid(format!(
                    "unsafe tar path {}",
                    path.display()
                )))
            }
        }
    }
    if pieces.is_empty() {
        return Err(Error::Invalid("empty normalized tar path".into()));
    }
    Ok(pieces.join("/"))
}
fn inventory(
    layout: &Path,
    d: &Descriptor,
) -> Result<(BTreeMap<String, FileRecord>, String, u64), Error> {
    let path = verify_stream(layout, d)?;
    let file = File::open(path)?;
    let reader: Box<dyn Read> = if d.media_type.ends_with("+gzip") || d.media_type.contains(".gzip")
    {
        Box::new(GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut archive = tar::Archive::new(reader);
    let mut result = BTreeMap::new();
    let mut layer_hash = Sha256::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = normalize(&entry.path()?)?;
        let mut h = Sha256::new();
        let size = io::copy(&mut entry, &mut HashingWriter(&mut h))?;
        let digest = format!("sha256:{}", hex::encode(h.finalize()));
        result.insert(path.clone(), FileRecord { path, digest, size });
    }
    // The validated layer stream is the source of both diff_id and unpacked size.
    let path = verify_stream(layout, d)?;
    let file = File::open(path)?;
    let mut reader: Box<dyn Read> =
        if d.media_type.ends_with("+gzip") || d.media_type.contains(".gzip") {
            Box::new(GzDecoder::new(file))
        } else {
            Box::new(file)
        };
    let mut count = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        layer_hash.update(&buf[..n]);
        count = count
            .checked_add(n as u64)
            .ok_or_else(|| Error::Invalid("unpacked layer size overflow".into()))?;
    }
    Ok((
        result,
        format!("sha256:{}", hex::encode(layer_hash.finalize())),
        count,
    ))
}
struct HashingWriter<'a>(&'a mut Sha256);
impl io::Write for HashingWriter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.update(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn image(
    layout: &Path,
    selector: &str,
) -> Result<(Descriptor, Platform, Vec<Descriptor>, Vec<String>), Error> {
    let (desc, p) = selected_manifest(layout, selector)?;
    let value: Manifest = serde_json::from_slice(&read_verified(layout, &desc)?)?;
    let config = value
        .config
        .ok_or_else(|| Error::Invalid("manifest has no image config".into()))?;
    let config: ImageConfig = serde_json::from_slice(&read_verified(layout, &config)?)?;
    if config.rootfs.kind != "layers" || config.rootfs.diff_ids.len() != value.layers.len() {
        return Err(Error::Invalid(
            "image config rootfs does not match manifest layers".into(),
        ));
    }
    let expected_nonempty = config.history.iter().filter(|h| !h.empty_layer).count();
    if !config.history.is_empty() && expected_nonempty != value.layers.len() {
        return Err(Error::Invalid(
            "image config history does not match manifest layers".into(),
        ));
    }
    Ok((desc, p, value.layers, config.rootfs.diff_ids))
}
pub fn compare(base: &Path, target: &Path, platform: &str) -> Result<Report, Error> {
    let (bm, bp, bl, bdiff) = image(base, platform)?;
    let (tm, tp, tl, tdiff) = image(target, platform)?;
    if bp.os != "unknown"
        && tp.os != "unknown"
        && (bp.os != tp.os || bp.architecture != tp.architecture || bp.variant != tp.variant)
    {
        return Err(Error::Invalid(
            "selected images have different platforms".into(),
        ));
    }
    let mut base_files = BTreeMap::new();
    let mut base_layers = BTreeSet::new();
    let mut base_unpacked = 0u64;
    for (l, expected) in bl.iter().zip(&bdiff) {
        base_layers.insert(l.digest.clone());
        let (inventory, diff_id, unpacked_size) = inventory(base, l)?;
        if diff_id != *expected {
            return Err(Error::Invalid(format!(
                "diff_id mismatch for layer {}",
                l.digest
            )));
        }
        base_unpacked = base_unpacked
            .checked_add(unpacked_size)
            .ok_or_else(|| Error::Invalid("base unpacked size overflow".into()))?;
        for (k, v) in inventory {
            base_files.insert(k, v);
        }
    }
    let mut target_files = BTreeMap::new();
    let mut target_unpacked = 0u64;
    for (l, expected) in tl.iter().zip(&tdiff) {
        let (inventory, diff_id, unpacked_size) = inventory(target, l)?;
        if diff_id != *expected {
            return Err(Error::Invalid(format!(
                "diff_id mismatch for layer {}",
                l.digest
            )));
        }
        target_unpacked = target_unpacked
            .checked_add(unpacked_size)
            .ok_or_else(|| Error::Invalid("target unpacked size overflow".into()))?;
        for (k, v) in inventory {
            target_files.insert(k, v);
        }
    }
    let mut files = Vec::new();
    for (path, t) in &target_files {
        match base_files.get(path) {
            Some(b) if b.digest == t.digest => {}
            Some(b) => files.push(Change {
                path: path.clone(),
                kind: "modified".into(),
                base_digest: Some(b.digest.clone()),
                target_digest: Some(t.digest.clone()),
                target_size: Some(t.size),
            }),
            None => files.push(Change {
                path: path.clone(),
                kind: "added".into(),
                base_digest: None,
                target_digest: Some(t.digest.clone()),
                target_size: Some(t.size),
            }),
        }
    }
    for (path, b) in &base_files {
        if !target_files.contains_key(path) {
            files.push(Change {
                path: path.clone(),
                kind: "removed".into(),
                base_digest: Some(b.digest.clone()),
                target_digest: None,
                target_size: None,
            })
        }
    }
    let base_bytes = bl.iter().map(|d| d.size).sum();
    let target_bytes = tl.iter().map(|d| d.size).sum();
    let reused = tl
        .iter()
        .filter(|d| base_layers.contains(&d.digest))
        .map(|d| d.size)
        .sum::<u64>();
    let transfer = target_bytes - reused;
    let ratio = if target_bytes == 0 {
        0.0
    } else {
        reused as f64 / target_bytes as f64
    };
    let reusable_layers = tl
        .iter()
        .filter(|d| base_layers.contains(&d.digest))
        .map(|d| d.digest.clone())
        .collect::<Vec<_>>();
    let reuse_plan = tl
        .iter()
        .map(|d| {
            if base_layers.contains(&d.digest) {
                format!("reuse {} ({} bytes)", d.digest, d.size)
            } else {
                format!("transfer {} ({} bytes)", d.digest, d.size)
            }
        })
        .collect();
    Ok(Report {
        platform: if tp.os == "unknown" { bp } else { tp },
        base_manifest_digest: bm.digest,
        target_manifest_digest: tm.digest,
        base_layer_bytes: base_bytes,
        target_layer_bytes: target_bytes,
        base_unpacked_bytes: base_unpacked,
        target_unpacked_bytes: target_unpacked,
        unpacked_size_delta_bytes: i64::try_from(target_unpacked).unwrap_or(i64::MAX)
            - i64::try_from(base_unpacked).unwrap_or(i64::MAX),
        reused_layer_bytes: reused,
        estimated_transfer_bytes: transfer,
        deduplication_ratio: ratio,
        reusable_layers,
        files,
        reuse_plan,
    })
}
