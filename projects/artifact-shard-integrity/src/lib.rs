use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const VERSION: u8 = 1;
pub const MAX_SHARDS: usize = 100_000;
pub const MAX_SHARD_BYTES: u64 = 1 << 40;
pub const MAX_MANIFEST_BYTES: u64 = 32 << 20;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u8,
    pub shards: Vec<Shard>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub path: String,
    pub length: u64,
    pub sha256: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub version: u8,
    pub shards: Vec<ShardResult>,
    pub merkle_root: Option<String>,
    pub complete: bool,
}
#[derive(Debug, Serialize)]
pub struct ShardResult {
    pub path: String,
    pub status: String,
    pub detail: Option<String>,
}
#[derive(Debug)]
pub enum Error {
    Io(String),
    Invalid(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(s) | Self::Invalid(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Io("I/O error".into())
    }
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(Error::Invalid("manifest exceeds size limit".into()));
        }
        let m: Self = serde_json::from_slice(bytes)
            .map_err(|_| Error::Invalid("invalid manifest JSON".into()))?;
        if m.version != VERSION {
            return Err(Error::Invalid(format!(
                "unsupported manifest version {}",
                m.version
            )));
        }
        if m.shards.is_empty() || m.shards.len() > MAX_SHARDS {
            return Err(Error::Invalid("shard count outside allowed range".into()));
        }
        for (i, s) in m.shards.iter().enumerate() {
            let p = Path::new(&s.path);
            if s.path.is_empty()
                || s.path.len() > 4096
                || p.is_absolute()
                || p.components().any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(Error::Invalid(format!("invalid shard path at index {i}")));
            }
            if s.length > MAX_SHARD_BYTES {
                return Err(Error::Invalid(format!(
                    "shard length exceeds limit at index {i}"
                )));
            }
            if s.sha256.len() != 64 || !s.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::Invalid(format!("invalid SHA-256 at index {i}")));
            }
        }
        Ok(m)
    }
}
fn leaf(shard: &Shard) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"artifact-shard-leaf-v1\0");
    h.update((shard.path.len() as u64).to_be_bytes());
    h.update(shard.path.as_bytes());
    h.update(shard.length.to_be_bytes());
    h.update(hex::decode(&shard.sha256).expect("validated digest"));
    h.finalize().into()
}
fn node(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"artifact-shard-node-v1\0");
    h.update(a);
    h.update(b);
    h.finalize().into()
}
pub fn merkle_root(shards: &[Shard]) -> String {
    if shards.is_empty() {
        return hex::encode(Sha256::digest(b"artifact-shard-empty-v1\0"));
    }
    let mut level: Vec<[u8; 32]> = shards.iter().map(leaf).collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            next.push(if pair.len() == 2 {
                node(&pair[0], &pair[1])
            } else {
                pair[0]
            });
        }
        level = next;
    }
    hex::encode(level[0])
}
pub fn verify(m: &Manifest, root: &Path) -> Report {
    let base = match root.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            return Report {
                version: VERSION,
                shards: m
                    .shards
                    .iter()
                    .map(|s| ShardResult {
                        path: s.path.clone(),
                        status: "malformed".into(),
                        detail: Some("invalid configured root".into()),
                    })
                    .collect(),
                merkle_root: None,
                complete: false,
            }
        }
    };
    let mut results = Vec::with_capacity(m.shards.len());
    let mut all = true;
    for s in &m.shards {
        let joined: PathBuf = base.join(&s.path);
        let result = (|| -> Result<(), String> {
            let canon = joined.canonicalize().map_err(|e| -> String {
                if e.kind() == io::ErrorKind::NotFound {
                    "missing shard".into()
                } else {
                    "cannot resolve shard".into()
                }
            })?;
            if !canon.starts_with(&base) {
                return Err("path escapes configured root".into());
            }
            let mut f = File::open(canon).map_err(|_| "cannot open shard")?;
            let mut h = Sha256::new();
            let mut len = 0u64;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = f.read(&mut buf).map_err(|_| "read error")?;
                if n == 0 {
                    break;
                }
                len = len.checked_add(n as u64).ok_or("length overflow")?;
                if len > s.length {
                    return Err(format!(
                        "length mismatch: expected {}, observed more",
                        s.length
                    ));
                }
                h.update(&buf[..n]);
            }
            if len != s.length {
                return Err(format!("length mismatch: expected {}, got {len}", s.length));
            }
            if hex::encode(h.finalize()) != s.sha256.to_ascii_lowercase() {
                return Err("digest mismatch".into());
            }
            Ok(())
        })();
        match result {
            Ok(()) => results.push(ShardResult {
                path: s.path.clone(),
                status: "verified".into(),
                detail: None,
            }),
            Err(e) => {
                all = false;
                let status = if e == "missing shard" {
                    "missing"
                } else if e.contains("mismatch")
                    || e.contains("escapes")
                    || e.starts_with("cannot resolve")
                    || e.starts_with("cannot open")
                    || e.starts_with("read error")
                {
                    "mismatched"
                } else {
                    "malformed"
                };
                results.push(ShardResult {
                    path: s.path.clone(),
                    status: status.into(),
                    detail: Some(e),
                });
            }
        }
    }
    Report {
        version: VERSION,
        shards: results,
        merkle_root: if all {
            Some(merkle_root(&m.shards))
        } else {
            None
        },
        complete: all,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_does_not_expose_configured_root_path_on_error() {
        let sensitive_path = Path::new("/definitely-private-root-name");
        let manifest = Manifest {
            version: VERSION,
            shards: vec![Shard {
                path: "part.bin".into(),
                length: 0,
                sha256: hex::encode(Sha256::digest([])),
            }],
        };

        let report = verify(&manifest, sensitive_path);
        let serialized = serde_json::to_string(&report).unwrap();

        assert!(!report.complete);
        assert!(!serialized.contains("definitely-private-root-name"));
        assert!(serialized.contains("invalid configured root"));
    }
}
