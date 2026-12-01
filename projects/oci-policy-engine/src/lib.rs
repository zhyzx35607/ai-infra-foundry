use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    #[serde(rename = "mediaType")]
    pub media_type: String,
    pub digest: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    pub os: String,
    pub architecture: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "mediaType", default)]
    pub media_type: String,
    #[serde(default)]
    pub config: Option<Descriptor>,
    #[serde(default)]
    pub layers: Vec<Descriptor>,
    #[serde(default)]
    pub manifests: Vec<Descriptor>,
    #[serde(default)]
    pub annotations: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    pub allowed_platforms: Vec<Platform>,
    #[serde(default = "default_algorithms")]
    pub digest_algorithms: Vec<String>,
    #[serde(default)]
    pub max_manifest_bytes: Option<u64>,
    #[serde(default)]
    pub max_layer_bytes: Option<u64>,
    #[serde(default)]
    pub max_total_layer_bytes: Option<u64>,
    #[serde(default)]
    pub required_labels: Vec<String>,
    #[serde(default)]
    pub allowed_media_types: Vec<String>,
    #[serde(default)]
    pub deny_digests: Vec<String>,
    #[serde(default)]
    pub allow_digests: Vec<String>,
    #[serde(default)]
    pub expected_manifest_digest: Option<String>,
}
fn default_algorithms() -> Vec<String> {
    vec!["sha256".into()]
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub source: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub passed: bool,
    pub findings: Vec<Finding>,
}

fn finding(
    out: &mut Vec<Finding>,
    code: &str,
    source: impl Into<String>,
    message: impl Into<String>,
) {
    out.push(Finding {
        code: code.into(),
        source: source.into(),
        message: message.into(),
    });
}

fn valid_digest(digest: &str, algorithms: &[String]) -> bool {
    let Some((algorithm, encoded)) = digest.split_once(':') else {
        return false;
    };
    let bytes = match algorithm {
        "sha256" => 64,
        "sha384" => 96,
        "sha512" => 128,
        _ => return false,
    };
    algorithms.iter().any(|a| a == algorithm)
        && encoded.len() == bytes
        && encoded
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn descriptor(d: &Descriptor, source: &str, policy: &Policy, out: &mut Vec<Finding>) {
    if !valid_digest(&d.digest, &policy.digest_algorithms) {
        finding(
            out,
            "invalid_digest",
            format!("{source}.digest"),
            format!(
                "digest {} is malformed or uses a disallowed algorithm",
                d.digest
            ),
        );
    }
    if d.media_type.trim().is_empty() || !d.media_type.contains('/') {
        finding(
            out,
            "invalid_media_type",
            format!("{source}.mediaType"),
            "media type must be a non-empty type/subtype value",
        );
    }
    if !policy.allowed_media_types.is_empty() && !policy.allowed_media_types.contains(&d.media_type)
    {
        finding(
            out,
            "media_type_denied",
            format!("{source}.mediaType"),
            format!("media type {} is not allowed", d.media_type),
        );
    }
}

pub fn evaluate(manifest: &Manifest, raw: &[u8], policy: &Policy) -> Report {
    let mut findings = Vec::new();
    if manifest.schema_version != 2 {
        finding(
            &mut findings,
            "schema_version",
            "manifest.schemaVersion",
            "OCI image schemaVersion must be 2",
        );
    }
    if let Some(limit) = policy.max_manifest_bytes {
        if raw.len() as u64 > limit {
            finding(
                &mut findings,
                "manifest_too_large",
                "manifest",
                format!("manifest is {} bytes; limit is {limit}", raw.len()),
            );
        }
    }
    if manifest.layers.is_empty() && manifest.manifests.is_empty() {
        finding(
            &mut findings,
            "empty_artifact",
            "manifest.layers",
            "manifest has no layers or child manifests",
        );
    }
    if !policy.allow_digests.is_empty()
        && !policy
            .allow_digests
            .iter()
            .any(|v| v == &manifest_digest(raw))
    {
        finding(
            &mut findings,
            "digest_not_allowed",
            "manifest.digest",
            "manifest digest is not in the allow list",
        );
    }
    if let Some(expected) = &policy.expected_manifest_digest {
        if expected != &manifest_digest(raw) {
            finding(
                &mut findings,
                "digest_mismatch",
                "manifest.digest",
                format!("computed {}, expected {expected}", manifest_digest(raw)),
            );
        }
    }
    if policy
        .deny_digests
        .iter()
        .any(|v| v == &manifest_digest(raw))
    {
        finding(
            &mut findings,
            "digest_denied",
            "manifest.digest",
            "manifest digest is explicitly denied",
        );
    }
    if !policy.required_labels.is_empty() {
        let labels = manifest.config.as_ref().map(|_| ());
        let _ = labels;
        for label in &policy.required_labels {
            if !manifest.annotations.contains_key(label) {
                finding(
                    &mut findings,
                    "required_label_missing",
                    format!("manifest.annotations.{label}"),
                    format!("required label {label} is missing"),
                );
            }
        }
    }
    let mut total = 0u64;
    for (i, layer) in manifest.layers.iter().enumerate() {
        let src = format!("manifest.layers[{i}]");
        descriptor(layer, &src, policy, &mut findings);
        total = total.saturating_add(layer.size);
        if let Some(limit) = policy.max_layer_bytes {
            if layer.size > limit {
                finding(
                    &mut findings,
                    "layer_too_large",
                    format!("{src}.size"),
                    format!("layer is {} bytes; limit is {limit}", layer.size),
                );
            }
        }
    }
    if let Some(limit) = policy.max_total_layer_bytes {
        if total > limit {
            finding(
                &mut findings,
                "layers_too_large",
                "manifest.layers",
                format!("layers total {total} bytes; limit is {limit}"),
            );
        }
    }
    for (i, child) in manifest.manifests.iter().enumerate() {
        let src = format!("manifest.manifests[{i}]");
        descriptor(child, &src, policy, &mut findings);
        match &child.platform {
            Some(platform)
                if !policy.allowed_platforms.is_empty()
                    && !policy.allowed_platforms.contains(platform) =>
            {
                finding(
                    &mut findings,
                    "platform_denied",
                    format!("{src}.platform"),
                    format!(
                        "platform {}/{}{} is not allowed",
                        platform.os,
                        platform.architecture,
                        platform
                            .variant
                            .as_ref()
                            .map(|v| format!("/{v}"))
                            .unwrap_or_default()
                    ),
                )
            }
            Some(_) => {}
            None if !policy.allowed_platforms.is_empty() => finding(
                &mut findings,
                "platform_missing",
                format!("{src}.platform"),
                "child manifest descriptor has no platform",
            ),
            None => {}
        }
    }
    if let Some(config) = &manifest.config {
        descriptor(config, "manifest.config", policy, &mut findings);
    }
    findings
        .sort_by(|a, b| (&a.source, &a.code, &a.message).cmp(&(&b.source, &b.code, &b.message)));
    Report {
        passed: findings.is_empty(),
        findings,
    }
}

pub fn manifest_digest(raw: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{}", hex::encode(Sha256::digest(raw)))
}

pub fn evaluate_files(
    manifest_path: &Path,
    policy_path: &Path,
) -> Result<Report, Box<dyn std::error::Error>> {
    let raw = fs::read(manifest_path)?;
    let value: Value = serde_json::from_slice(&raw)?;
    let manifest: Manifest = serde_json::from_value(value)?;
    let policy: Policy = serde_json::from_slice(&fs::read(policy_path)?)?;
    let report = evaluate(&manifest, &raw, &policy);
    Ok(report)
}

pub fn supported_algorithms(policy: &Policy) -> BTreeSet<&str> {
    policy
        .digest_algorithms
        .iter()
        .map(String::as_str)
        .collect()
}
