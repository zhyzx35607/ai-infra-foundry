use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DESCRIPTORS: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Platform {
    pub architecture: String,
    #[serde(default)]
    pub os: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Descriptor {
    pub media_type: String,
    pub digest: String,
    pub size: u64,
    #[serde(default)]
    pub platform: Option<Platform>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    #[serde(default)]
    pub media_type: String,
    #[serde(default)]
    pub config: Option<Descriptor>,
    #[serde(default)]
    pub layers: Vec<Descriptor>,
    #[serde(default)]
    pub manifests: Vec<Descriptor>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Inventory {
    #[serde(default)]
    pub packages: Vec<Package>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Package {
    pub name: String,
    pub version: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageInput {
    pub index: Manifest,
    #[serde(default)]
    pub manifests: BTreeMap<String, Manifest>,
    #[serde(default)]
    pub inventories: BTreeMap<String, Inventory>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub platform: Option<Platform>,
    pub detail: String,
    pub evidence: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Analysis {
    pub before_digest: String,
    pub after_digest: String,
    pub findings: Vec<Finding>,
}

#[derive(Debug)]
pub struct Error(String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn fail(s: impl Into<String>) -> Error {
    Error(s.into())
}
pub fn parse_input(bytes: &[u8]) -> Result<ImageInput, Error> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(fail("input exceeds byte limit"));
    }
    let input: ImageInput =
        serde_json::from_slice(bytes).map_err(|e| fail(format!("invalid image JSON: {e}")))?;
    validate_manifest(&input.index, true)?;
    if input.index.manifests.len() > MAX_DESCRIPTORS {
        return Err(fail("too many index descriptors"));
    }
    for (digest, m) in &input.manifests {
        validate_digest(digest)?;
        validate_manifest(m, false)?;
    }
    for (key, inv) in &input.inventories {
        validate_digest(key)?;
        if inv.packages.len() > 100_000 {
            return Err(fail("too many packages"));
        }
        for p in &inv.packages {
            if p.name.is_empty() || p.version.is_empty() {
                return Err(fail("package name and version must be nonempty"));
            }
        }
    }
    Ok(input)
}
fn validate_manifest(m: &Manifest, index: bool) -> Result<(), Error> {
    if m.schema_version != 2 {
        return Err(fail("schemaVersion must be 2"));
    }
    if m.layers.len() > MAX_DESCRIPTORS || m.manifests.len() > MAX_DESCRIPTORS {
        return Err(fail("too many descriptors"));
    }
    for d in m.layers.iter().chain(&m.manifests).chain(m.config.iter()) {
        validate_digest(&d.digest)?;
        if d.media_type.is_empty() {
            return Err(fail("descriptor mediaType is required"));
        }
    }
    if index && m.manifests.is_empty() {
        return Err(fail("image index must contain manifests"));
    }
    if !index && m.layers.is_empty() {
        return Err(fail("image manifest must contain layers"));
    }
    Ok(())
}
fn validate_digest(s: &str) -> Result<(), Error> {
    let Some(h) = s.strip_prefix("sha256:") else {
        return Err(fail("digest must use sha256"));
    };
    if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(fail("invalid sha256 digest"));
    }
    Ok(())
}
pub fn content_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}
fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut data = input.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    for chunk in data.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, b) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*b);
        }
        for i in 16..64 {
            let a = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let b = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(a)
                .wrapping_add(w[i - 7])
                .wrapping_add(b);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}
fn platform_key(p: &Platform) -> String {
    format!(
        "{}/{}/{}",
        p.os,
        p.architecture,
        p.variant.as_deref().unwrap_or("")
    )
}

pub fn analyze(before: &ImageInput, after: &ImageInput) -> Analysis {
    let mut findings = Vec::new();
    let bm: BTreeMap<String, &Descriptor> = before
        .index
        .manifests
        .iter()
        .filter_map(|d| d.platform.as_ref().map(|p| (platform_key(p), d)))
        .collect();
    let am: BTreeMap<String, &Descriptor> = after
        .index
        .manifests
        .iter()
        .filter_map(|d| d.platform.as_ref().map(|p| (platform_key(p), d)))
        .collect();
    for (k, d) in &bm {
        if !am.contains_key(k) {
            findings.push(Finding {
                code: "platform_removed".into(),
                platform: d.platform.clone(),
                detail: "platform variant removed".into(),
                evidence: vec![format!("before.index.manifests[{}]", d.digest)],
            });
        }
    }
    for (k, d) in &am {
        if !bm.contains_key(k) {
            findings.push(Finding {
                code: "platform_added".into(),
                platform: d.platform.clone(),
                detail: "platform variant added".into(),
                evidence: vec![format!("after.index.manifests[{}]", d.digest)],
            });
        }
    }
    for k in bm.keys().filter(|k| am.contains_key(*k)) {
        let b = bm[k];
        let a = am[k];
        let p = b.platform.clone();
        let (Some(bmfest), Some(amfest)) = (
            before.manifests.get(&b.digest),
            after.manifests.get(&a.digest),
        ) else {
            findings.push(Finding {
                code: "manifest_missing".into(),
                platform: p,
                detail: "manifest metadata is missing".into(),
                evidence: vec![
                    format!("before.manifests.{}", b.digest),
                    format!("after.manifests.{}", a.digest),
                ],
            });
            continue;
        };
        if b.digest != a.digest {
            findings.push(Finding {
                code: "platform_altered".into(),
                platform: p.clone(),
                detail: "manifest digest changed".into(),
                evidence: vec![
                    format!("before.index.manifests[{}]", b.digest),
                    format!("after.index.manifests[{}]", a.digest),
                ],
            });
        }
        let old_size: i128 = bmfest.layers.iter().map(|l| l.size as i128).sum();
        let new_size: i128 = amfest.layers.iter().map(|l| l.size as i128).sum();
        if old_size != new_size {
            findings.push(Finding {
                code: "compressed_size_delta".into(),
                platform: p.clone(),
                detail: format!(
                    "compressed bytes {old_size} -> {new_size} (delta {})",
                    new_size - old_size
                ),
                evidence: vec![
                    format!("before.manifests.{}.layers", b.digest),
                    format!("after.manifests.{}.layers", a.digest),
                ],
            });
        }
        let old: BTreeSet<String> = bmfest.layers.iter().map(|l| l.digest.clone()).collect();
        let new: BTreeSet<String> = amfest.layers.iter().map(|l| l.digest.clone()).collect();
        let reuse = old.intersection(&new).count();
        findings.push(Finding {
            code: "layer_reuse".into(),
            platform: p.clone(),
            detail: format!(
                "{reuse} exact layer(s) reused, {} before and {} after",
                bmfest.layers.len(),
                amfest.layers.len()
            ),
            evidence: vec![
                format!("before.manifests.{}.layers", b.digest),
                format!("after.manifests.{}.layers", a.digest),
            ],
        });
        if bmfest
            .layers
            .iter()
            .map(|l| &l.digest)
            .ne(amfest.layers.iter().map(|l| &l.digest))
        {
            let reordered = old == new && bmfest.layers.len() == amfest.layers.len();
            findings.push(Finding {
                code: if reordered {
                    "layer_reordered"
                } else {
                    "layer_replaced"
                }
                .into(),
                platform: p.clone(),
                detail: if reordered {
                    "layer order changed".into()
                } else {
                    "layer set changed".into()
                },
                evidence: vec![
                    format!("before.manifests.{}.layers", b.digest),
                    format!("after.manifests.{}.layers", a.digest),
                ],
            });
        }
        let bi = before.inventories.get(&b.digest);
        let ai = after.inventories.get(&a.digest);
        if let (Some(bi), Some(ai)) = (bi, ai) {
            let bs: BTreeSet<Package> = bi.packages.iter().cloned().collect();
            let as_: BTreeSet<Package> = ai.packages.iter().cloned().collect();
            let added: Vec<_> = as_.difference(&bs).cloned().collect();
            let removed: Vec<_> = bs.difference(&as_).cloned().collect();
            if !added.is_empty() || !removed.is_empty() {
                findings.push(Finding {
                    code: "package_inventory_delta".into(),
                    platform: p,
                    detail: format!("added {:?}; removed {:?}", added, removed),
                    evidence: vec![
                        format!("before.inventories.{}.packages", b.digest),
                        format!("after.inventories.{}.packages", a.digest),
                    ],
                });
            }
        }
    }
    Analysis {
        before_digest: content_digest(&serde_json::to_vec(&before.index).unwrap_or_default()),
        after_digest: content_digest(&serde_json::to_vec(&after.index).unwrap_or_default()),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_digest_and_reports_reuse() {
        assert!(validate_digest("sha256:abc").is_err());
        let d = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let layer = Descriptor {
            media_type: "application/vnd.oci.image.layer.v1.tar".into(),
            digest: d.into(),
            size: 10,
            platform: None,
        };
        let p = Platform {
            architecture: "amd64".into(),
            os: "linux".into(),
            variant: None,
        };
        let manifest = Manifest {
            schema_version: 2,
            media_type: String::new(),
            config: None,
            layers: vec![layer],
            manifests: vec![],
        };
        let desc = Descriptor {
            media_type: "application/vnd.oci.image.manifest.v1+json".into(),
            digest: d.into(),
            size: 20,
            platform: Some(p),
        };
        let x = ImageInput {
            index: Manifest {
                schema_version: 2,
                media_type: String::new(),
                config: None,
                layers: vec![],
                manifests: vec![desc],
            },
            manifests: BTreeMap::from([(d.into(), manifest)]),
            inventories: BTreeMap::new(),
        };
        let a = analyze(&x, &x);
        assert!(a
            .findings
            .iter()
            .any(|f| f.code == "layer_reuse" && f.detail.starts_with("1 exact")));
    }
}
