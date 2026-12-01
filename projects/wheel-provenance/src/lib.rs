use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Read},
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub compressed_bytes: u64,
    pub uncompressed_bytes: u64,
    pub entries: usize,
    pub path_bytes: usize,
    pub ratio: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            compressed_bytes: 128 << 20,
            uncompressed_bytes: 512 << 20,
            entries: 4096,
            path_bytes: 1024,
            ratio: 200,
        }
    }
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub message: String,
    pub path: Option<String>,
}
fn finding(code: &str, message: impl Into<String>, path: Option<&str>) -> Finding {
    Finding {
        code: code.into(),
        message: message.into(),
        path: path.map(str::to_owned),
    }
}
#[derive(Debug)]
pub struct EntryData {
    pub name: String,
    pub bytes: Vec<u8>,
}

fn le16(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?))
}
fn le32(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?))
}

/// Reads ZIP central-directory records and inflates one member at a time under caller limits.
pub fn read_wheel(data: &[u8], limits: &Limits) -> Result<Vec<EntryData>, Finding> {
    if data.len() as u64 > limits.compressed_bytes {
        return Err(finding(
            "COMPRESSED_LIMIT",
            "archive exceeds compressed-size limit",
            None,
        ));
    }
    let start = data.len().saturating_sub(65_557);
    let eocd = (start..data.len().saturating_sub(3))
        .rev()
        .find(|&i| data.get(i..i + 4) == Some(b"PK\x05\x06"));
    let Some(eocd) = eocd else {
        return Err(finding(
            "ZIP_FORMAT",
            "end-of-central-directory record missing",
            None,
        ));
    };
    let count = le16(data, eocd + 10)
        .ok_or_else(|| finding("ZIP_FORMAT", "truncated directory record", None))?
        as usize;
    let dir_size = le32(data, eocd + 12)
        .ok_or_else(|| finding("ZIP_FORMAT", "truncated directory record", None))?
        as usize;
    let dir_off = le32(data, eocd + 16)
        .ok_or_else(|| finding("ZIP_FORMAT", "truncated directory record", None))?
        as usize;
    if count > limits.entries {
        return Err(finding(
            "ENTRY_COUNT_LIMIT",
            "archive exceeds entry-count limit",
            None,
        ));
    }
    if dir_off.checked_add(dir_size).is_none_or(|v| v > data.len()) {
        return Err(finding(
            "ZIP_FORMAT",
            "central directory outside archive",
            None,
        ));
    }
    let mut pos = dir_off;
    let mut result = Vec::with_capacity(count);
    let mut total = 0u64;
    let mut names = HashSet::new();
    for _ in 0..count {
        if data.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            return Err(finding(
                "ZIP_FORMAT",
                "invalid central-directory entry",
                None,
            ));
        }
        let method =
            le16(data, pos + 10).ok_or_else(|| finding("ZIP_FORMAT", "truncated entry", None))?;
        let csize = le32(data, pos + 20)
            .ok_or_else(|| finding("ZIP_FORMAT", "truncated entry", None))?
            as usize;
        let usize_ = le32(data, pos + 24)
            .ok_or_else(|| finding("ZIP_FORMAT", "truncated entry", None))?
            as usize;
        let nl = le16(data, pos + 28).unwrap_or(0) as usize;
        let xl = le16(data, pos + 30).unwrap_or(0) as usize;
        let cl = le16(data, pos + 32).unwrap_or(0) as usize;
        let name_bytes = data
            .get(pos + 46..pos + 46 + nl)
            .ok_or_else(|| finding("ZIP_FORMAT", "truncated filename", None))?;
        if nl > limits.path_bytes {
            return Err(finding(
                "PATH_LENGTH_LIMIT",
                "entry path exceeds limit",
                None,
            ));
        }
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        if name.starts_with('/')
            || name.contains('\\')
            || name.split('/').any(|p| p == "..")
            || name.as_bytes().contains(&0)
        {
            return Err(finding(
                "PATH_TRAVERSAL",
                "unsafe archive path",
                Some(&name),
            ));
        }
        if !names.insert(name.clone()) {
            return Err(finding(
                "DUPLICATE_PATH",
                "duplicate archive path",
                Some(&name),
            ));
        }
        total = total
            .checked_add(usize_ as u64)
            .ok_or_else(|| finding("SIZE_OVERFLOW", "uncompressed size overflow", Some(&name)))?;
        if total > limits.uncompressed_bytes {
            return Err(finding(
                "UNCOMPRESSED_LIMIT",
                "archive exceeds uncompressed-size limit",
                Some(&name),
            ));
        }
        if usize_ as u64 > (csize as u64).saturating_mul(limits.ratio).max(1024) {
            return Err(finding(
                "COMPRESSION_RATIO_LIMIT",
                "entry exceeds compression-ratio limit",
                Some(&name),
            ));
        }
        let local = le32(data, pos + 42)
            .ok_or_else(|| finding("ZIP_FORMAT", "truncated local header offset", Some(&name)))?
            as usize;
        if data.get(local..local + 4) != Some(b"PK\x03\x04") {
            return Err(finding(
                "ZIP_FORMAT",
                "invalid local file header",
                Some(&name),
            ));
        }
        let lnl = le16(data, local + 26).unwrap_or(0) as usize;
        let lxl = le16(data, local + 28).unwrap_or(0) as usize;
        let body = local
            .checked_add(30 + lnl + lxl)
            .ok_or_else(|| finding("ZIP_FORMAT", "local header overflow", Some(&name)))?;
        let compressed = data
            .get(body..body.saturating_add(csize))
            .ok_or_else(|| finding("ZIP_FORMAT", "truncated compressed member", Some(&name)))?;
        let bytes = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(usize_.min(1 << 20));
                let decoder = DeflateDecoder::new(Cursor::new(compressed));
                decoder
                    .take(usize_ as u64 + 1)
                    .read_to_end(&mut out)
                    .map_err(|_| finding("DEFLATE_ERROR", "invalid deflate stream", Some(&name)))?;
                out
            }
            _ => {
                return Err(finding(
                    "ZIP_METHOD",
                    "unsupported compression method",
                    Some(&name),
                ))
            }
        };
        if bytes.len() != usize_ {
            return Err(finding(
                "SIZE_MISMATCH",
                "inflated size differs from directory metadata",
                Some(&name),
            ));
        }
        let crc = le32(data, pos + 16).unwrap_or(0);
        if crc32fast::hash(&bytes) != crc {
            return Err(finding("CRC_MISMATCH", "entry CRC mismatch", Some(&name)));
        }
        result.push(EntryData { name, bytes });
        pos = pos
            .checked_add(46 + nl + xl + cl)
            .ok_or_else(|| finding("ZIP_FORMAT", "directory offset overflow", None))?;
    }
    Ok(result)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProvenanceInput {
    pub subject: Option<String>,
    pub sha256: Option<String>,
    pub builder: Option<String>,
    pub signature: Option<String>,
    #[serde(default)]
    pub key_id: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Claims {
    pub subject: String,
    pub sha256: String,
    pub builder: String,
}
pub trait ProvenanceVerifier {
    fn verify(
        &self,
        input: &ProvenanceInput,
        expected_subject: &str,
        expected_sha256: &str,
    ) -> Vec<Finding>;
}
/// Supplies trusted Ed25519 public keys indexed by provenance key ID.
pub trait TrustStore {
    fn key(&self, key_id: &str) -> Option<[u8; 32]>;
}
#[derive(Default)]
pub struct NoTrustStore;
impl TrustStore for NoTrustStore {
    fn key(&self, _: &str) -> Option<[u8; 32]> {
        None
    }
}
pub struct Ed25519Verifier<'a, T: TrustStore> {
    pub trust_store: &'a T,
}
impl<T: TrustStore> ProvenanceVerifier for Ed25519Verifier<'_, T> {
    fn verify(&self, p: &ProvenanceInput, subject: &str, digest: &str) -> Vec<Finding> {
        let mut findings = StructuralVerifier.verify(p, subject, digest);
        if findings.iter().any(|f| {
            matches!(
                f.code.as_str(),
                "PROVENANCE_MISSING" | "PROVENANCE_MALFORMED" | "PROVENANCE_MISMATCH"
            )
        }) {
            return findings;
        }
        let (Some(key_id), Some(encoded)) = (&p.key_id, &p.signature) else {
            return findings;
        };
        let decoded =
            base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, encoded);
        let signature = decoded
            .ok()
            .and_then(|bytes| <[u8; 64]>::try_from(bytes).ok());
        if signature.is_none() {
            findings.push(finding(
                "PROVENANCE_MALFORMED",
                "signature must be a base64url-encoded 64-byte Ed25519 signature",
                None,
            ));
            return findings;
        }
        let key_bytes = self.trust_store.key(key_id);
        let valid = signature
            .zip(key_bytes)
            .and_then(|(sig, key)| {
                VerifyingKey::from_bytes(&key)
                    .ok()
                    .map(|k| (k, Signature::from_bytes(&sig)))
            })
            .is_some_and(|(key, sig)| key.verify(&signed_claims(p), &sig).is_ok());
        if !valid {
            findings.push(finding(
                "PROVENANCE_SIGNATURE_INVALID",
                "signature is invalid or key is not trusted",
                None,
            ));
        }
        findings
    }
}
fn signed_claims(p: &ProvenanceInput) -> Vec<u8> {
    format!(
        "{}\n{}\n{}",
        p.subject.as_deref().unwrap_or(""),
        p.sha256.as_deref().unwrap_or(""),
        p.builder.as_deref().unwrap_or("")
    )
    .into_bytes()
}
#[derive(Default)]
pub struct StructuralVerifier;
impl ProvenanceVerifier for StructuralVerifier {
    fn verify(&self, p: &ProvenanceInput, subject: &str, digest: &str) -> Vec<Finding> {
        let mut f = Vec::new();
        for (field, value) in [
            ("subject", &p.subject),
            ("sha256", &p.sha256),
            ("builder", &p.builder),
            ("signature", &p.signature),
        ] {
            if value.as_ref().is_none_or(|v| v.is_empty()) {
                f.push(finding(
                    "PROVENANCE_MISSING",
                    format!("missing {field} claim"),
                    None,
                ));
            }
        }
        if p.sha256
            .as_ref()
            .is_some_and(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            f.push(finding(
                "PROVENANCE_MALFORMED",
                "sha256 claim must contain 64 hexadecimal characters",
                None,
            ));
        }
        if p.subject.as_deref().is_some_and(|v| v != subject) {
            f.push(finding(
                "PROVENANCE_MISMATCH",
                "subject claim does not match wheel",
                None,
            ));
        }
        if p.sha256
            .as_ref()
            .is_some_and(|v| v.to_ascii_lowercase() != digest)
        {
            f.push(finding(
                "PROVENANCE_MISMATCH",
                "sha256 claim does not match wheel",
                None,
            ));
        }
        f
    }
}

fn norm_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '_' || c == '.' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}
fn sha256(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn record_digest(algo: &str, b: &[u8]) -> Option<String> {
    let raw = match algo {
        "sha256" => Sha256::digest(b).to_vec(),
        "sha384" => Sha384::digest(b).to_vec(),
        "sha512" => Sha512::digest(b).to_vec(),
        _ => return None,
    };
    Some(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        raw,
    ))
}
#[derive(Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub entries: usize,
    pub verified_record_entries: usize,
}
pub fn audit(
    filename: &str,
    data: &[u8],
    limits: &Limits,
    provenance: Option<&ProvenanceInput>,
) -> Report {
    audit_with_verifier(filename, data, limits, provenance, &StructuralVerifier)
}
pub fn audit_with_verifier(
    filename: &str,
    data: &[u8],
    limits: &Limits,
    provenance: Option<&ProvenanceInput>,
    verifier: &dyn ProvenanceVerifier,
) -> Report {
    let mut findings = Vec::new();
    let parts: Vec<_> = filename
        .strip_suffix(".whl")
        .unwrap_or("")
        .split('-')
        .collect();
    if parts.len() != 5 {
        findings.push(finding(
            "WHEEL_FILENAME",
            "wheel filename must contain five components and .whl",
            Some(filename),
        ));
    }
    let entries = match read_wheel(data, limits) {
        Ok(x) => x,
        Err(e) => {
            return Report {
                findings: vec![e],
                entries: 0,
                verified_record_entries: 0,
            }
        }
    };
    let map: BTreeMap<_, _> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.bytes.as_slice()))
        .collect();
    let mut verified = 0;
    let metadata_path = entries
        .iter()
        .find(|e| e.name.ends_with(".dist-info/METADATA"));
    let record = entries
        .iter()
        .find(|e| e.name.ends_with(".dist-info/RECORD"));
    let mut dist_name = String::new();
    let mut version = String::new();
    if let Some(m) = metadata_path {
        let text = String::from_utf8_lossy(&m.bytes);
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Name: ") {
                dist_name = v.into()
            }
            if let Some(v) = line.strip_prefix("Version: ") {
                version = v.into()
            }
        }
        if parts.len() == 5 && (norm_name(parts[0]) != norm_name(&dist_name) || parts[1] != version)
        {
            findings.push(finding(
                "METADATA_MISMATCH",
                "wheel filename identity differs from METADATA",
                Some(&m.name),
            ));
        }
    } else {
        findings.push(finding(
            "METADATA_MISSING",
            "wheel METADATA is missing",
            None,
        ));
    }
    if let Some(r) = record {
        let text = String::from_utf8_lossy(&r.bytes);
        for line in text.lines() {
            let cols: Vec<_> = line.split(',').collect();
            if cols.len() != 3 {
                findings.push(finding(
                    "RECORD_MALFORMED",
                    "RECORD row must have three columns",
                    Some(&r.name),
                ));
                continue;
            }
            if cols[0] == r.name {
                continue;
            }
            let Some(bytes) = map.get(cols[0]) else {
                findings.push(finding(
                    "RECORD_PATH_MISSING",
                    "RECORD references absent path",
                    Some(cols[0]),
                ));
                continue;
            };
            if !cols[1].is_empty() {
                let Some((alg, digest)) = cols[1].split_once('=') else {
                    findings.push(finding(
                        "RECORD_MALFORMED",
                        "invalid RECORD digest syntax",
                        Some(cols[0]),
                    ));
                    continue;
                };
                match record_digest(alg, bytes) {
                    Some(want) if want == digest => verified += 1,
                    _ => findings.push(finding(
                        "RECORD_DIGEST_MISMATCH",
                        "RECORD digest mismatch or unsupported algorithm",
                        Some(cols[0]),
                    )),
                }
            }
            if !cols[2].is_empty() && cols[2].parse::<usize>().ok() != Some(bytes.len()) {
                findings.push(finding(
                    "RECORD_SIZE_MISMATCH",
                    "RECORD size mismatch",
                    Some(cols[0]),
                ));
            }
        }
    } else {
        findings.push(finding("RECORD_MISSING", "wheel RECORD is missing", None));
    }
    if let Some(p) = provenance {
        let subject = format!("{}=={}", dist_name, version);
        findings.extend(verifier.verify(p, &subject, &sha256(data)));
    }
    findings.sort_by(|a, b| (&a.code, &a.path, &a.message).cmp(&(&b.code, &b.path, &b.message)));
    Report {
        findings,
        entries: entries.len(),
        verified_record_entries: verified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use ed25519_dalek::{Signer, SigningKey};
    struct TestStore([u8; 32]);
    impl TrustStore for TestStore {
        fn key(&self, id: &str) -> Option<[u8; 32]> {
            (id == "fixture-key").then_some(self.0)
        }
    }
    #[test]
    fn rejects_non_zip_and_distinguishes_provenance_claim_states() {
        assert_eq!(
            read_wheel(b"not a zip", &Limits::default())
                .unwrap_err()
                .code,
            "ZIP_FORMAT"
        );
        let missing = ProvenanceInput {
            subject: None,
            sha256: None,
            builder: None,
            signature: None,
            key_id: None,
        };
        assert_eq!(
            StructuralVerifier
                .verify(&missing, "demo==1", &"00".repeat(32))
                .len(),
            4
        );
        let malformed = ProvenanceInput {
            subject: Some("demo==1".into()),
            sha256: Some("bad".into()),
            builder: Some("ci".into()),
            signature: Some("sig".into()),
            key_id: None,
        };
        assert!(StructuralVerifier
            .verify(&malformed, "other==1", &"00".repeat(32))
            .iter()
            .any(|f| f.code == "PROVENANCE_MALFORMED"));
        assert!(StructuralVerifier
            .verify(&malformed, "other==1", &"00".repeat(32))
            .iter()
            .any(|f| f.code == "PROVENANCE_MISMATCH"));
    }

    #[test]
    fn verifies_trusted_signature_and_reports_tampering_separately() {
        let signing = SigningKey::from_bytes(&[7; 32]);
        let store = TestStore(signing.verifying_key().to_bytes());
        let verifier = Ed25519Verifier {
            trust_store: &store,
        };
        let mut claims = ProvenanceInput {
            subject: Some("demo==1".into()),
            sha256: Some("00".repeat(32)),
            builder: Some("ci".into()),
            signature: None,
            key_id: Some("fixture-key".into()),
        };
        claims.signature =
            Some(URL_SAFE_NO_PAD.encode(signing.sign(&signed_claims(&claims)).to_bytes()));
        assert!(verifier
            .verify(&claims, "demo==1", &"00".repeat(32))
            .is_empty());
        claims.signature = Some(URL_SAFE_NO_PAD.encode(signing.sign(b"tampered").to_bytes()));
        assert!(verifier
            .verify(&claims, "demo==1", &"00".repeat(32))
            .iter()
            .any(|f| f.code == "PROVENANCE_SIGNATURE_INVALID"));
    }
}
