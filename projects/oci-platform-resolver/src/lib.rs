use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_document_bytes: usize,
    pub max_descriptors: usize,
    pub max_string_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_document_bytes: 4 * 1024 * 1024,
            max_descriptors: 4096,
            max_string_bytes: 1024,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Platform {
    pub architecture: String,
    pub os: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub os_features: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Descriptor {
    #[serde(rename = "mediaType")]
    pub media_type: String,
    pub digest: String,
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Index {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    #[serde(rename = "mediaType", default)]
    media_type: Option<String>,
    manifests: Vec<Descriptor>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    #[serde(rename = "mediaType", default)]
    media_type: Option<String>,
    config: Descriptor,
    layers: Vec<Descriptor>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CandidateResult {
    pub descriptor: Descriptor,
    pub status: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolution {
    pub requested: Platform,
    pub selected: Option<Descriptor>,
    pub candidates: Vec<CandidateResult>,
    pub findings: Vec<Finding>,
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantPolicy {
    Exact,
    AllowUnspecified,
    Ignore,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolveOptions {
    pub variant_policy: VariantPolicy,
    pub allow_unspecified_platform: bool,
}

impl Default for ResolveOptions {
    fn default() -> Self {
        Self {
            variant_policy: VariantPolicy::Exact,
            allow_unspecified_platform: false,
        }
    }
}

pub fn resolve(
    index_bytes: &[u8],
    requested: Platform,
    limits: Limits,
    options: ResolveOptions,
) -> Result<Resolution, String> {
    if index_bytes.len() > limits.max_document_bytes {
        return Err(format!(
            "resource limit: index is {} bytes, maximum is {}",
            index_bytes.len(),
            limits.max_document_bytes
        ));
    }
    let index: Index =
        serde_json::from_slice(index_bytes).map_err(|e| format!("index JSON: {e}"))?;
    if index.manifests.len() > limits.max_descriptors {
        return Err(format!(
            "resource limit: {} descriptors, maximum is {}",
            index.manifests.len(),
            limits.max_descriptors
        ));
    }
    let mut findings = Vec::new();
    if index.schema_version != 2 {
        findings.push(finding(
            "invalid_schema_version",
            "schemaVersion",
            format!("expected 2, got {}", index.schema_version),
        ));
    }
    if let Some(mt) = &index.media_type {
        if mt != OCI_INDEX && mt != DOCKER_LIST {
            findings.push(finding(
                "unsupported_index_media_type",
                "mediaType",
                format!("unsupported media type {mt}"),
            ));
        }
    }
    let mut platforms: BTreeMap<(String, String, Option<String>), usize> = BTreeMap::new();
    for (i, desc) in index.manifests.iter().enumerate() {
        let path = format!("manifests[{i}]");
        validate_descriptor(desc, &path, limits, &mut findings);
        if desc.media_type != OCI_MANIFEST && desc.media_type != DOCKER_MANIFEST {
            findings.push(finding(
                "unsupported_manifest_media_type",
                format!("{path}.mediaType"),
                format!("unsupported media type {}", desc.media_type),
            ));
        }
        match &desc.platform {
            Some(p) => {
                validate_platform(p, &format!("{path}.platform"), limits, &mut findings);
                let key = (p.os.clone(), p.architecture.clone(), p.variant.clone());
                if let Some(previous) = platforms.insert(key, i) {
                    findings.push(finding(
                        "duplicate_platform",
                        format!("{path}.platform"),
                        format!("duplicates platform on manifests[{previous}]"),
                    ));
                }
            }
            None => findings.push(finding(
                "missing_platform",
                format!("{path}.platform"),
                "descriptor has no platform",
            )),
        }
    }
    let invalid: Vec<String> = findings
        .iter()
        .filter(|f| f.code != "missing_platform")
        .map(|f| f.path.clone())
        .collect();
    let mut candidates = Vec::new();
    let mut matches = Vec::new();
    for (i, desc) in index.manifests.iter().enumerate() {
        let path = format!("manifests[{i}]");
        if invalid
            .iter()
            .any(|p| p == &path || p.starts_with(&format!("{path}.")))
        {
            candidates.push(CandidateResult {
                descriptor: desc.clone(),
                status: "rejected".into(),
                reason: "descriptor has validation findings".into(),
            });
            continue;
        }
        let Some(p) = &desc.platform else {
            let accepted = options.allow_unspecified_platform;
            candidates.push(CandidateResult {
                descriptor: desc.clone(),
                status: if accepted { "fallback" } else { "rejected" }.into(),
                reason: "platform is unspecified".into(),
            });
            if accepted {
                matches.push(i);
            }
            continue;
        };
        if p.os != requested.os || p.architecture != requested.architecture {
            candidates.push(CandidateResult {
                descriptor: desc.clone(),
                status: "rejected".into(),
                reason: "operating system or architecture does not match".into(),
            });
            continue;
        }
        let variant_match = match options.variant_policy {
            VariantPolicy::Exact => p.variant == requested.variant,
            VariantPolicy::AllowUnspecified => {
                p.variant == requested.variant || p.variant.is_none()
            }
            VariantPolicy::Ignore => true,
        };
        if variant_match {
            let reason = if p.variant == requested.variant {
                "exact platform match"
            } else {
                "variant fallback"
            };
            candidates.push(CandidateResult {
                descriptor: desc.clone(),
                status: if p.variant == requested.variant {
                    "match"
                } else {
                    "fallback"
                }
                .into(),
                reason: reason.into(),
            });
            matches.push(i);
        } else {
            candidates.push(CandidateResult {
                descriptor: desc.clone(),
                status: "rejected".into(),
                reason: "variant does not match policy".into(),
            });
        }
    }
    let ambiguous = matches.len() > 1;
    if ambiguous {
        findings.push(finding(
            "ambiguous_match",
            "manifests",
            format!("{} descriptors match requested platform", matches.len()),
        ));
    }
    let selected = if matches.len() == 1 {
        Some(index.manifests[matches[0]].clone())
    } else {
        None
    };
    Ok(Resolution {
        requested,
        selected,
        candidates,
        findings,
        ambiguous,
    })
}

pub fn validate_manifest(bytes: &[u8], limits: Limits) -> Result<Vec<Finding>, String> {
    if bytes.len() > limits.max_document_bytes {
        return Err(format!(
            "resource limit: manifest is {} bytes, maximum is {}",
            bytes.len(),
            limits.max_document_bytes
        ));
    }
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("manifest JSON: {e}"))?;
    let mut findings = Vec::new();
    if manifest.schema_version != 2 {
        findings.push(finding(
            "invalid_schema_version",
            "schemaVersion",
            format!("expected 2, got {}", manifest.schema_version),
        ));
    }
    if let Some(mt) = &manifest.media_type {
        if mt != OCI_MANIFEST && mt != DOCKER_MANIFEST {
            findings.push(finding(
                "unsupported_manifest_media_type",
                "mediaType",
                format!("unsupported media type {mt}"),
            ));
        }
    }
    validate_descriptor(&manifest.config, "config", limits, &mut findings);
    for (i, layer) in manifest.layers.iter().enumerate() {
        validate_descriptor(layer, &format!("layers[{i}]"), limits, &mut findings);
    }
    Ok(findings)
}

fn validate_descriptor(d: &Descriptor, path: &str, limits: Limits, findings: &mut Vec<Finding>) {
    if d.size < 0 {
        findings.push(finding(
            "invalid_size",
            format!("{path}.size"),
            "size must be non-negative",
        ));
    }
    if d.digest.len() > limits.max_string_bytes || d.media_type.len() > limits.max_string_bytes {
        findings.push(finding(
            "string_limit",
            path,
            format!(
                "descriptor string exceeds {} bytes",
                limits.max_string_bytes
            ),
        ));
    }
    let mut parts = d.digest.splitn(2, ':');
    let algorithm = parts.next().unwrap_or_default();
    let encoded = parts.next().unwrap_or_default();
    let valid_hex = !encoded.is_empty() && encoded.bytes().all(|b| b.is_ascii_hexdigit());
    let valid_algorithm = !algorithm.is_empty()
        && algorithm.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || b == b'_'
                || b == b'+'
                || b == b'.'
                || b == b'-'
        });
    if !valid_algorithm || !valid_hex || d.digest.matches(':').count() != 1 {
        findings.push(finding(
            "invalid_digest",
            format!("{path}.digest"),
            "digest must use algorithm:hex format",
        ));
    }
    if d.media_type.is_empty() {
        findings.push(finding(
            "missing_media_type",
            format!("{path}.mediaType"),
            "media type must not be empty",
        ));
    }
}

fn validate_platform(p: &Platform, path: &str, limits: Limits, findings: &mut Vec<Finding>) {
    for (name, value) in [("os", &p.os), ("architecture", &p.architecture)] {
        if value.is_empty() {
            findings.push(finding(
                "missing_platform_field",
                format!("{path}.{name}"),
                "field must not be empty",
            ));
        }
        if value.len() > limits.max_string_bytes {
            findings.push(finding(
                "string_limit",
                format!("{path}.{name}"),
                format!("string exceeds {} bytes", limits.max_string_bytes),
            ));
        }
    }
    if let Some(v) = &p.variant {
        if v.len() > limits.max_string_bytes {
            findings.push(finding(
                "string_limit",
                format!("{path}.variant"),
                format!("string exceeds {} bytes", limits.max_string_bytes),
            ));
        }
    }
}

fn finding(
    code: impl Into<String>,
    path: impl Into<String>,
    message: impl Into<String>,
) -> Finding {
    Finding {
        code: code.into(),
        path: path.into(),
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn requested(variant: Option<&str>) -> Platform {
        Platform {
            os: "linux".into(),
            architecture: "arm64".into(),
            variant: variant.map(str::to_owned),
            os_version: None,
            os_features: BTreeMap::new(),
        }
    }
    fn descriptor(variant: Option<&str>, digest: &str) -> String {
        format!(
            r#"{{"mediaType":"{OCI_MANIFEST}","digest":"{digest}","size":123,"platform":{{"os":"linux","architecture":"arm64"{}}}}}"#,
            variant
                .map(|v| format!(",\"variant\":\"{v}\""))
                .unwrap_or_default()
        )
    }
    fn index(items: &[String]) -> Vec<u8> {
        format!(
            r#"{{"schemaVersion":2,"mediaType":"{OCI_INDEX}","manifests":[{}]}}"#,
            items.join(",")
        )
        .into_bytes()
    }
    #[test]
    fn variant_policy_and_ambiguity_are_explicit() {
        let bytes = index(&[
            descriptor(Some("v8"), "sha256:aa"),
            descriptor(None, "sha256:bb"),
        ]);
        let exact = resolve(
            &bytes,
            requested(Some("v8")),
            Limits::default(),
            ResolveOptions::default(),
        )
        .unwrap();
        assert_eq!(exact.selected.unwrap().digest, "sha256:aa");
        let fallback = resolve(
            &bytes,
            requested(Some("v8")),
            Limits::default(),
            ResolveOptions {
                variant_policy: VariantPolicy::AllowUnspecified,
                allow_unspecified_platform: false,
            },
        )
        .unwrap();
        assert!(fallback.ambiguous);
        assert!(fallback.selected.is_none());
    }
    #[test]
    fn malformed_descriptor_and_limits_are_reported() {
        let bytes = index(&[descriptor(None, "bad")]);
        let result = resolve(
            &bytes,
            requested(None),
            Limits::default(),
            ResolveOptions::default(),
        )
        .unwrap();
        assert!(result.findings.iter().any(|f| f.code == "invalid_digest"));
        assert!(resolve(
            &bytes,
            requested(None),
            Limits {
                max_document_bytes: 1,
                ..Limits::default()
            },
            ResolveOptions::default()
        )
        .unwrap_err()
        .contains("resource limit"));
    }
}
