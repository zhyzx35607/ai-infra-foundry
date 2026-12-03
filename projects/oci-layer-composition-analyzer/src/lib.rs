//! Offline analysis of OCI image layer reuse from a local image layout.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Take},
    path::{Path, PathBuf},
};

const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
const DOCKER_INDEX: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
const DOCKER_CONFIG: &str = "application/vnd.docker.container.image.v1+json";
const MAX_COMPARISON_CELLS: usize = 16_777_216;

/// Limits on metadata reads and descriptor expansion.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Maximum bytes in any one index, manifest, or config document.
    pub max_metadata_bytes: u64,
    /// Maximum combined bytes read from all metadata documents.
    pub max_total_metadata_bytes: u64,
    /// Maximum image manifests reached through the index tree.
    pub max_images: usize,
    /// Maximum layer descriptors across all image manifests.
    pub max_layers: usize,
    /// Maximum nested index depth below `index.json`.
    pub max_index_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_metadata_bytes: 4 * 1024 * 1024,
            max_total_metadata_bytes: 64 * 1024 * 1024,
            max_images: 512,
            max_layers: 4096,
            max_index_depth: 8,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub version: u8,
    pub images: Vec<ImageReport>,
    /// Layer-to-image adjacency list, ordered by bytes saved and then digest.
    pub layers: Vec<LayerReport>,
    pub fleet: FleetReport,
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
}

#[derive(Debug, Serialize)]
pub struct ImageReport {
    pub name: String,
    pub manifest_digest: String,
    /// Sum of layer descriptor sizes, preserving repeated references in the manifest.
    pub compressed_bytes: u64,
    /// Bytes in layers referenced by this image and by no other image in the fleet.
    pub unique_bytes: u64,
    /// Number of layer descriptors in the manifest.
    pub layers: usize,
}

#[derive(Debug, Serialize)]
pub struct LayerReport {
    pub digest: String,
    pub size: u64,
    /// Number of distinct images that reference this layer.
    pub image_count: usize,
    /// Total descriptor occurrences, including repeated references within one image.
    pub reference_count: usize,
    pub images: Vec<String>,
    /// Bytes avoided by storing/transferring this digest once instead of per reference.
    pub duplicate_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct FleetReport {
    /// Sum of all layer descriptor sizes across image manifests.
    pub total_referenced_bytes: u64,
    /// Bytes retained after deduplicating identical layer digests.
    pub deduplicated_bytes: u64,
    pub unique_payload_bytes: u64,
    /// Difference between total references and unique layer payload bytes.
    pub duplicate_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub image: Option<String>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub from: String,
    pub to: String,
    /// Unmatched layer references present only in `to` after sequence alignment.
    pub added: Vec<LayerDelta>,
    /// Unmatched layer references present only in `from` after sequence alignment.
    pub removed: Vec<LayerDelta>,
    /// Different layer digests paired as replacements between unchanged sequence anchors.
    pub changed: Vec<LayerChange>,
    /// Total candidate layer bytes minus baseline layer bytes.
    pub byte_delta: i128,
}

#[derive(Clone, Debug, Serialize)]
pub struct LayerDelta {
    pub index: usize,
    pub digest: String,
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub struct LayerChange {
    pub from_index: usize,
    pub to_index: usize,
    pub from_digest: String,
    pub from_size: u64,
    pub to_digest: String,
    pub to_size: u64,
    pub byte_delta: i128,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: u32,
    #[serde(default)]
    media_type: Option<String>,
    manifests: Vec<Descriptor>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    media_type: String,
    digest: String,
    size: u64,
    #[serde(default)]
    platform: Option<Platform>,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Platform {
    os: String,
    architecture: String,
    #[serde(default)]
    variant: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    media_type: String,
    config: Descriptor,
    layers: Vec<Descriptor>,
}

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    rootfs: Option<RootFs>,
}

#[derive(Deserialize)]
struct RootFs {
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default)]
    diff_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug)]
struct Layer {
    digest: String,
    size: u64,
}

struct ImageData {
    name: String,
    manifest_digest: String,
    layers: Vec<Layer>,
}

#[derive(Default)]
struct LayerAggregate {
    size: u64,
    references: usize,
    images: BTreeSet<String>,
}

struct Analyzer<'a> {
    layout: &'a Path,
    limits: &'a Limits,
    metadata_bytes: u64,
    layer_count: usize,
    image_count: usize,
    diagnostics: Vec<Diagnostic>,
    images: Vec<ImageData>,
    names: BTreeSet<String>,
    layers: BTreeMap<String, LayerAggregate>,
}

/// Analyze a local OCI image layout. Only index, manifest, and config documents
/// are read; layer blob contents are never fetched or executed.
pub fn analyze(
    layout: &Path,
    limits: &Limits,
    compare: Option<(&str, &str)>,
) -> Result<Report, String> {
    let index_path = layout.join("index.json");
    let index_limit = limits
        .max_metadata_bytes
        .min(limits.max_total_metadata_bytes);
    let index_bytes = read_bounded(&index_path, index_limit)?;
    let mut analyzer = Analyzer {
        layout,
        limits,
        metadata_bytes: u64::try_from(index_bytes.len())
            .map_err(|_| "metadata size does not fit in u64".to_owned())?,
        layer_count: 0,
        image_count: 0,
        diagnostics: Vec::new(),
        images: Vec::new(),
        names: BTreeSet::new(),
        layers: BTreeMap::new(),
    };
    if analyzer.metadata_bytes > limits.max_total_metadata_bytes {
        return Err(format!(
            "total metadata input exceeds configured byte limit ({} > {})",
            analyzer.metadata_bytes, limits.max_total_metadata_bytes
        ));
    }

    let index = parse_index(&index_bytes, "index.json", None)?;
    if index.manifests.is_empty() {
        analyzer.diagnostic("empty_index", None, "index contains no image descriptors");
    }
    analyzer.visit_index(&index, None, 0)?;
    analyzer.finish(compare)
}

impl Analyzer<'_> {
    fn visit_index(
        &mut self,
        index: &Index,
        parent_name: Option<&str>,
        depth: usize,
    ) -> Result<(), String> {
        for (descriptor_index, descriptor) in index.manifests.iter().enumerate() {
            validate_descriptor(descriptor, "index descriptor")?;
            let label = descriptor_name(descriptor, descriptor_index);
            let name =
                parent_name.map_or_else(|| label.clone(), |parent| format!("{parent}/{label}"));

            match descriptor.media_type.as_str() {
                OCI_MANIFEST | DOCKER_MANIFEST => {
                    if self.image_count >= self.limits.max_images {
                        return Err(format!(
                            "image count exceeds configured limit {}",
                            self.limits.max_images
                        ));
                    }
                    self.image_count += 1;
                    if !self.names.insert(name.clone()) {
                        return Err(format!("duplicate image name in index: {name}"));
                    }
                    self.read_manifest(descriptor, &name)?;
                }
                OCI_INDEX | DOCKER_INDEX => {
                    if depth >= self.limits.max_index_depth {
                        return Err(format!(
                            "nested index depth exceeds configured limit {}",
                            self.limits.max_index_depth
                        ));
                    }
                    let path = blob_path(self.layout, &descriptor.digest)?;
                    let bytes = self.read_verified(&path, descriptor)?;
                    let nested = parse_index(&bytes, &name, Some(&descriptor.media_type))?;
                    if nested.manifests.is_empty() {
                        self.diagnostic(
                            "empty_index",
                            Some(&name),
                            "nested index contains no descriptors",
                        );
                    }
                    self.visit_index(&nested, Some(&name), depth + 1)?;
                }
                other => self.diagnostic(
                    "unsupported_descriptor_media_type",
                    Some(&name),
                    format!("skipped index descriptor with media type {other}"),
                ),
            }
        }
        Ok(())
    }

    fn read_manifest(&mut self, descriptor: &Descriptor, name: &str) -> Result<(), String> {
        let path = blob_path(self.layout, &descriptor.digest)?;
        let bytes = self.read_verified(&path, descriptor)?;
        let manifest: Manifest = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{name}: manifest JSON: {error}"))?;
        if manifest.schema_version != 2 {
            return Err(format!(
                "{name}: unsupported manifest schemaVersion {} (expected 2)",
                manifest.schema_version
            ));
        }
        if manifest.media_type != descriptor.media_type {
            return Err(format!(
                "{name}: manifest mediaType {} does not match index descriptor {}",
                manifest.media_type, descriptor.media_type
            ));
        }

        validate_descriptor(&manifest.config, "manifest config descriptor")?;
        if !matches!(
            manifest.config.media_type.as_str(),
            OCI_CONFIG | DOCKER_CONFIG
        ) {
            return Err(format!(
                "{name}: unsupported config media type {}",
                manifest.config.media_type
            ));
        }
        let config_path = blob_path(self.layout, &manifest.config.digest)?;
        let config_bytes = self.read_verified(&config_path, &manifest.config)?;
        let config: Config = serde_json::from_slice(&config_bytes)
            .map_err(|error| format!("{name}: config JSON: {error}"))?;
        self.check_config(&config, manifest.layers.len(), name);

        let mut layers = Vec::with_capacity(manifest.layers.len());
        for layer in &manifest.layers {
            validate_descriptor(layer, "manifest layer descriptor")
                .map_err(|error| format!("{name}: {error}"))?;
            self.layer_count += 1;
            if self.layer_count > self.limits.max_layers {
                return Err(format!(
                    "layer count exceeds configured limit {}",
                    self.limits.max_layers
                ));
            }
            if !known_layer_media_type(&layer.media_type) {
                self.diagnostic(
                    "unknown_layer_media_type",
                    Some(name),
                    format!(
                        "layer {} has unrecognized media type {}",
                        layer.digest, layer.media_type
                    ),
                );
            }
            let aggregate = self.layers.entry(layer.digest.clone()).or_default();
            if aggregate.references > 0 && aggregate.size != layer.size {
                return Err(format!(
                    "{name}: inconsistent sizes for layer {} ({} and {})",
                    layer.digest, aggregate.size, layer.size
                ));
            }
            aggregate.size = layer.size;
            aggregate.references = aggregate
                .references
                .checked_add(1)
                .ok_or_else(|| "layer reference count overflow".to_owned())?;
            aggregate.images.insert(name.to_owned());
            layers.push(Layer {
                digest: layer.digest.clone(),
                size: layer.size,
            });
        }

        self.images.push(ImageData {
            name: name.to_owned(),
            manifest_digest: descriptor.digest.clone(),
            layers,
        });
        Ok(())
    }

    fn check_config(&mut self, config: &Config, layer_count: usize, name: &str) {
        let Some(rootfs) = config.rootfs.as_ref() else {
            self.diagnostic(
                "missing_rootfs",
                Some(name),
                "config has no rootfs metadata",
            );
            return;
        };
        match rootfs.r#type.as_deref() {
            Some("layers") => {}
            Some(value) => self.diagnostic(
                "invalid_rootfs_type",
                Some(name),
                format!("config rootfs.type is {value:?}, expected \"layers\""),
            ),
            None => self.diagnostic(
                "missing_rootfs_type",
                Some(name),
                "config rootfs has no type",
            ),
        }
        let Some(diff_ids) = rootfs.diff_ids.as_ref() else {
            self.diagnostic(
                "missing_diff_ids",
                Some(name),
                "config rootfs has no diff_ids array",
            );
            return;
        };
        if diff_ids.len() != layer_count {
            self.diagnostic(
                "diff_id_count_mismatch",
                Some(name),
                format!(
                    "config has {} diff_ids for {layer_count} manifest layers",
                    diff_ids.len()
                ),
            );
        }
        for (index, digest) in diff_ids.iter().enumerate() {
            if !valid_digest(digest) {
                self.diagnostic(
                    "invalid_diff_id",
                    Some(name),
                    format!(
                        "config diff_ids[{index}] is not a supported SHA-256 or SHA-512 digest"
                    ),
                );
            }
        }
    }

    fn read_verified(&mut self, path: &Path, descriptor: &Descriptor) -> Result<Vec<u8>, String> {
        let remaining = self
            .limits
            .max_total_metadata_bytes
            .checked_sub(self.metadata_bytes)
            .ok_or_else(|| "total metadata byte limit was exceeded".to_owned())?;
        let limit = self.limits.max_metadata_bytes.min(remaining);
        let bytes = verify(path, descriptor, limit)?;
        self.metadata_bytes = self
            .metadata_bytes
            .checked_add(
                u64::try_from(bytes.len()).map_err(|_| "metadata size does not fit in u64")?,
            )
            .ok_or_else(|| "total metadata byte count overflow".to_owned())?;
        if self.metadata_bytes > self.limits.max_total_metadata_bytes {
            return Err(format!(
                "total metadata input exceeds configured byte limit ({} > {})",
                self.metadata_bytes, self.limits.max_total_metadata_bytes
            ));
        }
        Ok(bytes)
    }

    fn diagnostic(&mut self, code: &str, image: Option<&str>, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            code: code.to_owned(),
            image: image.map(str::to_owned),
            message: message.into(),
        });
    }

    fn finish(mut self, compare: Option<(&str, &str)>) -> Result<Report, String> {
        let mut total_referenced_bytes = 0u64;
        let mut unique_payload_bytes = 0u64;
        let mut layer_reports = Vec::with_capacity(self.layers.len());
        for (digest, aggregate) in &self.layers {
            let references = u64::try_from(aggregate.references)
                .map_err(|_| "layer reference count does not fit in u64".to_owned())?;
            let reference_bytes = aggregate
                .size
                .checked_mul(references)
                .ok_or_else(|| "fleet layer byte count overflow".to_owned())?;
            total_referenced_bytes = total_referenced_bytes
                .checked_add(reference_bytes)
                .ok_or_else(|| "fleet byte count overflow".to_owned())?;
            unique_payload_bytes = unique_payload_bytes
                .checked_add(aggregate.size)
                .ok_or_else(|| "fleet unique byte count overflow".to_owned())?;
            let duplicate_bytes = aggregate
                .size
                .checked_mul(references.saturating_sub(1))
                .ok_or_else(|| "layer duplicate byte count overflow".to_owned())?;
            layer_reports.push(LayerReport {
                digest: digest.clone(),
                size: aggregate.size,
                image_count: aggregate.images.len(),
                reference_count: aggregate.references,
                images: aggregate.images.iter().cloned().collect(),
                duplicate_bytes,
            });
        }
        layer_reports.sort_by(|left, right| {
            right
                .duplicate_bytes
                .cmp(&left.duplicate_bytes)
                .then_with(|| left.digest.cmp(&right.digest))
        });
        let duplicate_bytes = total_referenced_bytes
            .checked_sub(unique_payload_bytes)
            .ok_or_else(|| "unique layer bytes exceed referenced bytes".to_owned())?;

        let mut image_reports = Vec::with_capacity(self.images.len());
        for image in &self.images {
            let compressed_bytes = image.layers.iter().try_fold(0u64, |sum, layer| {
                sum.checked_add(layer.size)
                    .ok_or_else(|| format!("{}: image byte count overflow", image.name))
            })?;
            let unique_digests: BTreeSet<_> =
                image.layers.iter().map(|layer| &layer.digest).collect();
            let unique_bytes = unique_digests.into_iter().try_fold(0u64, |sum, digest| {
                let aggregate = self.layers.get(digest).expect("layer aggregate exists");
                if aggregate.images.len() == 1 {
                    sum.checked_add(aggregate.size)
                        .ok_or_else(|| format!("{}: unique image byte count overflow", image.name))
                } else {
                    Ok(sum)
                }
            })?;
            image_reports.push(ImageReport {
                name: image.name.clone(),
                manifest_digest: image.manifest_digest.clone(),
                compressed_bytes,
                unique_bytes,
                layers: image.layers.len(),
            });
        }

        let comparison = compare
            .map(|(from, to)| compare_images(&self.images, from, to))
            .transpose()?;
        Ok(Report {
            version: 1,
            images: image_reports,
            layers: layer_reports,
            fleet: FleetReport {
                total_referenced_bytes,
                deduplicated_bytes: unique_payload_bytes,
                unique_payload_bytes,
                duplicate_bytes,
            },
            diagnostics: std::mem::take(&mut self.diagnostics),
            comparison,
        })
    }
}

fn parse_index(
    bytes: &[u8],
    label: &str,
    expected_media_type: Option<&str>,
) -> Result<Index, String> {
    let index: Index =
        serde_json::from_slice(bytes).map_err(|error| format!("{label}: index JSON: {error}"))?;
    if index.schema_version != 2 {
        return Err(format!(
            "{label}: unsupported index schemaVersion {} (expected 2)",
            index.schema_version
        ));
    }
    if let Some(media_type) = index.media_type.as_deref() {
        if !matches!(media_type, OCI_INDEX | DOCKER_INDEX) {
            return Err(format!("{label}: unsupported index mediaType {media_type}"));
        }
        if expected_media_type.is_some_and(|expected| expected != media_type) {
            return Err(format!(
                "{label}: index mediaType {media_type} does not match descriptor {}",
                expected_media_type.unwrap_or_default()
            ));
        }
    } else if expected_media_type.is_some() {
        return Err(format!("{label}: indexed blob has no mediaType"));
    }
    Ok(index)
}

fn validate_descriptor(descriptor: &Descriptor, context: &str) -> Result<(), String> {
    if descriptor.media_type.trim().is_empty() {
        return Err(format!("{context}: descriptor mediaType is empty"));
    }
    if !valid_digest(&descriptor.digest) {
        return Err(format!(
            "{context}: invalid or unsupported digest {}",
            descriptor.digest
        ));
    }
    Ok(())
}

fn descriptor_name(descriptor: &Descriptor, index: usize) -> String {
    if let Some(name) = descriptor
        .annotations
        .get("org.opencontainers.image.ref.name")
        .filter(|name| !name.is_empty())
    {
        return name.clone();
    }
    if let Some(platform) = descriptor.platform.as_ref() {
        if !platform.os.is_empty() && !platform.architecture.is_empty() {
            let variant = platform
                .variant
                .as_deref()
                .filter(|variant| !variant.is_empty())
                .map(|variant| format!("-{variant}"))
                .unwrap_or_default();
            return format!("{}-{}{}", platform.os, platform.architecture, variant);
        }
    }
    format!("image-{index}")
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let path_metadata =
        fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !path_metadata.is_file() {
        return Err(format!(
            "{}: metadata input is not a regular file",
            path.display()
        ));
    }
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "{}: metadata input is not a regular file",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    let read_limit = limit.saturating_add(1);
    let mut reader: Take<File> = file.take(read_limit);
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(format!(
            "{}: input exceeds byte limit (more than {limit} bytes)",
            path.display()
        ));
    }
    Ok(bytes)
}

fn verify(path: &Path, descriptor: &Descriptor, limit: u64) -> Result<Vec<u8>, String> {
    let bytes = read_bounded(path, limit)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) != descriptor.size {
        return Err(format!("{}: descriptor size mismatch", path.display()));
    }
    let actual = digest_bytes(&bytes, &descriptor.digest)?;
    if actual != descriptor.digest {
        return Err(format!(
            "{}: digest mismatch: expected {}, got {actual}",
            path.display(),
            descriptor.digest
        ));
    }
    Ok(bytes)
}

fn blob_path(root: &Path, digest: &str) -> Result<PathBuf, String> {
    let (algorithm, encoded) =
        parse_digest(digest).ok_or_else(|| format!("invalid or unsupported digest {digest}"))?;
    Ok(root.join("blobs").join(algorithm).join(encoded))
}

fn parse_digest(digest: &str) -> Option<(&str, &str)> {
    let (algorithm, encoded) = digest.split_once(':')?;
    let expected_len = match algorithm {
        "sha256" => 64,
        "sha512" => 128,
        _ => return None,
    };
    if encoded.len() != expected_len
        || !encoded
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    Some((algorithm, encoded))
}

fn valid_digest(digest: &str) -> bool {
    parse_digest(digest).is_some()
}

fn digest_bytes(bytes: &[u8], digest: &str) -> Result<String, String> {
    let (algorithm, _) =
        parse_digest(digest).ok_or_else(|| format!("invalid or unsupported digest {digest}"))?;
    match algorithm {
        "sha256" => Ok(format!("sha256:{:x}", Sha256::digest(bytes))),
        "sha512" => Ok(format!("sha512:{:x}", Sha512::digest(bytes))),
        _ => Err(format!("unsupported digest algorithm {algorithm}")),
    }
}

fn known_layer_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        "application/vnd.oci.image.layer.v1.tar"
            | "application/vnd.oci.image.layer.v1.tar+gzip"
            | "application/vnd.oci.image.layer.v1.tar+zstd"
            | "application/vnd.oci.image.layer.nondistributable.v1.tar"
            | "application/vnd.oci.image.layer.nondistributable.v1.tar+gzip"
            | "application/vnd.oci.image.layer.nondistributable.v1.tar+zstd"
            | "application/vnd.docker.image.rootfs.diff.tar"
            | "application/vnd.docker.image.rootfs.diff.tar.gzip"
            | "application/vnd.docker.image.rootfs.foreign.diff.tar"
            | "application/vnd.docker.image.rootfs.foreign.diff.tar.gzip"
    )
}

fn compare_images(images: &[ImageData], from: &str, to: &str) -> Result<Comparison, String> {
    let baseline = images
        .iter()
        .find(|image| image.name == from)
        .ok_or_else(|| format!("comparison image not found: {from}"))?;
    let candidate = images
        .iter()
        .find(|image| image.name == to)
        .ok_or_else(|| format!("comparison image not found: {to}"))?;
    let cells = baseline
        .layers
        .len()
        .checked_mul(candidate.layers.len())
        .ok_or_else(|| "comparison alignment size overflow".to_owned())?;
    if cells > MAX_COMPARISON_CELLS {
        return Err(format!(
            "comparison alignment exceeds safety limit ({cells} cells > {MAX_COMPARISON_CELLS})"
        ));
    }

    let anchors = lcs_pairs(&baseline.layers, &candidate.layers);
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let (mut from_start, mut to_start) = (0, 0);
    for (from_anchor, to_anchor) in anchors.into_iter().chain(std::iter::once((
        baseline.layers.len(),
        candidate.layers.len(),
    ))) {
        let from_gap = from_start..from_anchor;
        let to_gap = to_start..to_anchor;
        let replacement_count = from_gap.len().min(to_gap.len());
        for offset in 0..replacement_count {
            let from_index = from_start + offset;
            let to_index = to_start + offset;
            let before = &baseline.layers[from_index];
            let after = &candidate.layers[to_index];
            changed.push(LayerChange {
                from_index,
                to_index,
                from_digest: before.digest.clone(),
                from_size: before.size,
                to_digest: after.digest.clone(),
                to_size: after.size,
                byte_delta: i128::from(after.size) - i128::from(before.size),
            });
        }
        for (index, layer) in baseline
            .layers
            .iter()
            .enumerate()
            .take(from_anchor)
            .skip(from_start + replacement_count)
        {
            removed.push(LayerDelta {
                index,
                digest: layer.digest.clone(),
                size: layer.size,
            });
        }
        for (index, layer) in candidate
            .layers
            .iter()
            .enumerate()
            .take(to_anchor)
            .skip(to_start + replacement_count)
        {
            added.push(LayerDelta {
                index,
                digest: layer.digest.clone(),
                size: layer.size,
            });
        }
        from_start = from_anchor.saturating_add(1);
        to_start = to_anchor.saturating_add(1);
    }
    let baseline_bytes = baseline
        .layers
        .iter()
        .map(|layer| i128::from(layer.size))
        .sum::<i128>();
    let candidate_bytes = candidate
        .layers
        .iter()
        .map(|layer| i128::from(layer.size))
        .sum::<i128>();
    Ok(Comparison {
        from: from.to_owned(),
        to: to.to_owned(),
        added,
        removed,
        changed,
        byte_delta: candidate_bytes - baseline_bytes,
    })
}

/// Return an order-preserving longest common subsequence as pairs of layer indexes.
/// Hirschberg's algorithm keeps memory linear in the candidate layer count.
fn lcs_pairs(baseline: &[Layer], candidate: &[Layer]) -> Vec<(usize, usize)> {
    fn recurse(
        baseline: &[Layer],
        candidate: &[Layer],
        baseline_offset: usize,
        candidate_offset: usize,
        output: &mut Vec<(usize, usize)>,
    ) {
        if baseline.is_empty() || candidate.is_empty() {
            return;
        }
        if baseline.len() == 1 {
            if let Some(index) = candidate
                .iter()
                .position(|layer| layer.digest == baseline[0].digest)
            {
                output.push((baseline_offset, candidate_offset + index));
            }
            return;
        }
        if candidate.len() == 1 {
            if let Some(index) = baseline
                .iter()
                .position(|layer| layer.digest == candidate[0].digest)
            {
                output.push((baseline_offset + index, candidate_offset));
            }
            return;
        }

        let midpoint = baseline.len() / 2;
        let left = lcs_lengths(&baseline[..midpoint], candidate, false, false);
        let right = lcs_lengths(&baseline[midpoint..], candidate, true, true);
        let split = (0..=candidate.len())
            .max_by_key(|index| left[*index] + right[candidate.len() - *index])
            .unwrap_or(0);
        recurse(
            &baseline[..midpoint],
            &candidate[..split],
            baseline_offset,
            candidate_offset,
            output,
        );
        recurse(
            &baseline[midpoint..],
            &candidate[split..],
            baseline_offset + midpoint,
            candidate_offset + split,
            output,
        );
    }

    let mut pairs = Vec::new();
    recurse(baseline, candidate, 0, 0, &mut pairs);
    pairs
}

fn lcs_lengths(
    baseline: &[Layer],
    candidate: &[Layer],
    reverse_baseline: bool,
    reverse_candidate: bool,
) -> Vec<usize> {
    let mut lengths = vec![0usize; candidate.len() + 1];
    for baseline_index in 0..baseline.len() {
        let before = if reverse_baseline {
            &baseline[baseline.len() - baseline_index - 1]
        } else {
            &baseline[baseline_index]
        };
        let mut diagonal = 0;
        for candidate_index in 0..candidate.len() {
            let after = if reverse_candidate {
                &candidate[candidate.len() - candidate_index - 1]
            } else {
                &candidate[candidate_index]
            };
            let prior_row = lengths[candidate_index + 1];
            lengths[candidate_index + 1] = if before.digest == after.digest {
                diagonal + 1
            } else {
                lengths[candidate_index + 1].max(lengths[candidate_index])
            };
            diagonal = prior_row;
        }
    }
    lengths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_validation_accepts_supported_encodings_only() {
        assert!(valid_digest(&format!("sha256:{}", "a".repeat(64))));
        assert!(valid_digest(&format!("sha512:{}", "b".repeat(128))));
        assert!(!valid_digest(&format!("sha256:{}", "A".repeat(64))));
        assert!(!valid_digest(&format!("sha256:{}", "a".repeat(63))));
        assert!(!valid_digest(&format!("sha1:{}", "a".repeat(40))));
    }

    #[test]
    fn sequence_comparison_aligns_insertions_before_pairing_replacements() {
        let layer = |name: char, size| Layer {
            digest: name.to_string(),
            size,
        };
        let baseline = ImageData {
            name: "base".to_owned(),
            manifest_digest: "unused".to_owned(),
            layers: vec![layer('a', 10), layer('b', 20)],
        };
        let candidate = ImageData {
            name: "candidate".to_owned(),
            manifest_digest: "unused".to_owned(),
            layers: vec![layer('x', 5), layer('a', 10), layer('c', 30)],
        };
        let comparison = compare_images(&[baseline, candidate], "base", "candidate").unwrap();
        assert_eq!(comparison.added.len(), 1);
        assert_eq!(comparison.added[0].index, 0);
        assert_eq!(comparison.removed.len(), 0);
        assert_eq!(comparison.changed.len(), 1);
        assert_eq!(comparison.changed[0].from_index, 1);
        assert_eq!(comparison.changed[0].to_index, 2);
        assert_eq!(comparison.changed[0].byte_delta, 10);
        assert_eq!(comparison.byte_delta, 15);
    }
}
