use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar";
pub const OCI_GZIP_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub media_type: String,
    pub digest: String,
    pub size: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema_version: u32,
    #[serde(default)]
    pub media_type: String,
    pub config: Descriptor,
    pub layers: Vec<Descriptor>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetadata {
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub layer: Option<usize>,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub churn: f64,
    #[serde(default)]
    pub reuse: f64,
    #[serde(default)]
    pub after: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub manifest: Manifest,
    #[serde(default)]
    pub files: Vec<FileMetadata>,
    #[serde(default)]
    pub repeat_pulls: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Weights {
    #[serde(default = "default_size")]
    pub size: f64,
    #[serde(default = "default_churn")]
    pub churn: f64,
    #[serde(default = "default_reuse")]
    pub reuse: f64,
}
fn default_size() -> f64 {
    1.0
}
fn default_churn() -> f64 {
    1.0
}
fn default_reuse() -> f64 {
    1.0
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            size: 1.0,
            churn: 1.0,
            reuse: 1.0,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    #[serde(default = "default_max_layer_bytes")]
    pub max_layer_bytes: u64,
    #[serde(default = "default_max_layers")]
    pub max_layers: usize,
    #[serde(default)]
    pub weights: Weights,
}
fn default_max_layer_bytes() -> u64 {
    512 << 20
}
fn default_max_layers() -> usize {
    128
}
impl Default for Options {
    fn default() -> Self {
        Self {
            max_layer_bytes: default_max_layer_bytes(),
            max_layers: default_max_layers(),
            weights: Weights::default(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: u64,
    pub max_files: usize,
    pub max_layers: usize,
    pub max_path_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 16 << 20,
            max_files: 200_000,
            max_layers: 1024,
            max_path_bytes: 4096,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub layers: Vec<PlannedLayer>,
    pub metrics: Metrics,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedLayer {
    pub index: usize,
    pub files: Vec<String>,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub unique_bytes: u64,
    pub repeat_pull_bytes: u64,
    pub layer_count: usize,
    pub cache_invalidation_bytes: u64,
    pub manifest_layer_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub before: Layout,
    pub proposed: Layout,
    pub assumptions: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn read_input(mut reader: impl Read, limits: &Limits) -> Result<Input, String> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limits.max_input_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limits.max_input_bytes {
        return Err("input exceeds configured byte limit".into());
    }
    let input: Input = serde_json::from_slice(&bytes).map_err(|e| format!("input JSON: {e}"))?;
    validate(&input, limits)?;
    Ok(input)
}

pub fn validate(input: &Input, limits: &Limits) -> Result<(), String> {
    let m = &input.manifest;
    if m.schema_version != 2 || (!m.media_type.is_empty() && m.media_type != OCI_MANIFEST) {
        return Err("unsupported OCI manifest schema or media type".into());
    }
    validate_descriptor(&m.config, "config", false)?;
    if m.layers.len() > limits.max_layers {
        return Err("layer count exceeds configured limit".into());
    }
    for (i, d) in m.layers.iter().enumerate() {
        validate_descriptor(d, &format!("layer {i}"), true)?;
    }
    let mut descriptor_sizes = BTreeMap::new();
    for d in std::iter::once(&m.config).chain(m.layers.iter()) {
        if let Some(previous_size) = descriptor_sizes.insert(&d.digest, d.size) {
            if previous_size != d.size {
                return Err(format!(
                    "descriptor {} is reused with inconsistent sizes",
                    d.digest
                ));
            }
        }
    }
    if input.files.len() > limits.max_files {
        return Err("file count exceeds configured limit".into());
    }
    let mut paths = BTreeSet::new();
    for f in &input.files {
        if f.path.is_empty()
            || f.path.len() > limits.max_path_bytes
            || f.path.starts_with('/')
            || f.path.split('/').any(|p| p == ".." || p.is_empty())
        {
            return Err(format!("invalid file path {:?}", f.path));
        }
        if !paths.insert(f.path.as_str()) {
            return Err(format!("duplicate file path {:?}", f.path));
        }
        if !f.churn.is_finite()
            || !(0.0..=1.0).contains(&f.churn)
            || !f.reuse.is_finite()
            || !(0.0..=1.0).contains(&f.reuse)
        {
            return Err(format!(
                "file {:?} churn and reuse must be finite values from 0 to 1",
                f.path
            ));
        }
        if let Some(i) = f.layer {
            if i >= m.layers.len() {
                return Err(format!("file {:?} references missing layer {i}", f.path));
            }
        }
        if let Some(d) = &f.digest {
            validate_digest(d).map_err(|_| format!("file {:?} has invalid digest", f.path))?;
        }
    }
    for f in &input.files {
        for dependency in &f.after {
            if !paths.contains(dependency.as_str()) {
                return Err(format!(
                    "file {:?} depends on unknown path {:?}",
                    f.path, dependency
                ));
            }
            if dependency == &f.path {
                return Err(format!("file {:?} depends on itself", f.path));
            }
        }
    }
    Ok(())
}
fn validate_descriptor(d: &Descriptor, label: &str, layer: bool) -> Result<(), String> {
    validate_digest(&d.digest).map_err(|_| format!("{label}: invalid sha256 digest"))?;
    if d.size == 0 {
        return Err(format!("{label}: descriptor size must be nonzero"));
    }
    let valid = if layer {
        d.media_type == OCI_LAYER || d.media_type == OCI_GZIP_LAYER
    } else {
        d.media_type == "application/vnd.oci.image.config.v1+json"
    };
    if !valid {
        return Err(format!(
            "{label}: unsupported descriptor media type {}",
            d.media_type
        ));
    }
    Ok(())
}
fn validate_digest(value: &str) -> Result<(), ()> {
    let h = value.strip_prefix("sha256:").ok_or(())?;
    if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(())
    }
}

pub fn plan(input: &Input, options: &Options, limits: &Limits) -> Result<Report, String> {
    validate(input, limits)?;
    if options.max_layer_bytes == 0 || options.max_layers == 0 {
        return Err("planning limits must be nonzero".into());
    }
    for w in [
        options.weights.size,
        options.weights.churn,
        options.weights.reuse,
    ] {
        if !w.is_finite() || w < 0.0 {
            return Err("objective weights must be finite and nonnegative".into());
        }
    }
    let mut warnings = Vec::new();
    if input.files.is_empty() {
        warnings.push("no per-file metadata supplied; regrouping cannot be recommended".into());
    }
    if input.files.iter().any(|f| f.layer.is_none()) {
        warnings.push("one or more files lack source-layer metadata; before-layout and invalidation estimates are incomplete".into());
    }
    if input.files.iter().any(|f| f.digest.is_none()) {
        warnings.push(
            "one or more files lack content digests; content-level deduplication is not assumed"
                .into(),
        );
    }
    let before = existing_layout(input);
    let proposed = propose(input, options)?;
    let mut assumptions = vec!["file digests identify byte-identical content only when supplied; OCI layer digests are not decomposed into file content".into(), "repeat-pull bytes equal unique planned bytes multiplied by repeatPulls; cache behavior is a metadata-based estimate".into(), "file ordering constraints are honored as precedence edges; paths not connected by an edge may move freely".into()];
    if input.files.iter().any(|f| f.layer.is_none()) {
        assumptions
            .push("files without source layer are excluded from before-layout accounting".into());
    }
    Ok(Report {
        before,
        proposed,
        assumptions: std::mem::take(&mut assumptions),
        warnings,
    })
}
fn existing_layout(input: &Input) -> Layout {
    let n = input.manifest.layers.len();
    let mut files = vec![Vec::new(); n];
    let mut bytes = vec![0u64; n];
    for f in &input.files {
        if let Some(i) = f.layer {
            files[i].push(f.path.clone());
            bytes[i] = bytes[i].saturating_add(f.size);
        }
    }
    for names in &mut files {
        names.sort();
    }
    let layers = (0..n)
        .map(|i| PlannedLayer {
            index: i,
            files: std::mem::take(&mut files[i]),
            bytes: bytes[i],
        })
        .collect();
    let unique = estimated_unique_bytes(&input.files);
    let invalidation = if input.files.iter().any(|f| f.layer.is_none()) {
        0
    } else {
        input
            .files
            .iter()
            .filter(|f| f.churn > 0.0)
            .filter_map(|f| f.layer)
            .flat_map(|i| i..n)
            .collect::<BTreeSet<_>>()
            .iter()
            .map(|i| bytes[*i])
            .sum()
    };
    let manifest_layer_bytes = input.manifest.layers.iter().map(|l| l.size).sum();
    Layout {
        layers,
        metrics: Metrics {
            unique_bytes: unique,
            repeat_pull_bytes: unique.saturating_mul(input.repeat_pulls),
            layer_count: n,
            cache_invalidation_bytes: invalidation,
            manifest_layer_bytes,
        },
    }
}
fn propose(input: &Input, options: &Options) -> Result<Layout, String> {
    let files = &input.files;
    let by_path: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();
    let mut indegree = vec![0usize; files.len()];
    let mut outgoing = vec![Vec::new(); files.len()];
    for (i, f) in files.iter().enumerate() {
        for dep in &f.after {
            let j = by_path[dep.as_str()];
            outgoing[j].push(i);
            indegree[i] += 1;
        }
    }
    let mut remaining: BTreeSet<usize> = (0..files.len()).collect();
    let mut ordered = Vec::new();
    while !remaining.is_empty() {
        let ready: Vec<usize> = remaining
            .iter()
            .copied()
            .filter(|i| indegree[*i] == 0)
            .collect();
        if ready.is_empty() {
            return Err("file ordering constraints contain a cycle".into());
        }
        // Group low-churn/high-reuse files first; size is a deterministic tie breaker and caps packing.
        let next = ready
            .into_iter()
            .min_by(|a, b| {
                priority(&files[*a], &options.weights)
                    .total_cmp(&priority(&files[*b], &options.weights))
                    .then(files[*a].path.cmp(&files[*b].path))
            })
            .unwrap();
        remaining.remove(&next);
        ordered.push(next);
        for target in &outgoing[next] {
            indegree[*target] -= 1;
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut sizes: Vec<u64> = Vec::new();
    for (position, i) in ordered.iter().copied().enumerate() {
        let f = &files[i];
        if f.size > options.max_layer_bytes {
            return Err(format!("file {:?} exceeds maximum layer size", f.path));
        }
        let dependency_layer = f
            .after
            .iter()
            .filter_map(|p| {
                ordered[..position]
                    .iter()
                    .position(|prior| files[*prior].path == *p)
            })
            .filter_map(|dependency_pos| {
                let path = &files[ordered[dependency_pos]].path;
                groups
                    .iter()
                    .position(|members| members.iter().any(|member| files[*member].path == *path))
            })
            .max();
        let can_fit = sizes
            .last()
            .is_some_and(|last| last.saturating_add(f.size) <= options.max_layer_bytes);
        let score = priority(f, &options.weights);
        // A positive separation score isolates churn-heavy files; low-churn/high-reuse files
        // remain together unless the byte cap or a dependency requires a new layer.
        let separate = !groups.is_empty()
            && score > 0.0
            && options.weights.churn + options.weights.reuse > 0.0;
        let layer = if can_fit && dependency_layer.is_none() && !separate {
            sizes.len() - 1
        } else {
            if sizes.len() >= options.max_layers {
                return Err("proposed layer count exceeds configured limit".into());
            }
            groups.push(Vec::new());
            sizes.push(0);
            sizes.len() - 1
        };
        if let Some(required) = dependency_layer {
            if layer <= required {
                return Err("ordering dependency cannot be placed after its predecessor".into());
            }
        }
        groups[layer].push(i);
        sizes[layer] += f.size;
    }
    let layers: Vec<PlannedLayer> = groups
        .into_iter()
        .enumerate()
        .map(|(index, members)| {
            let mut paths: Vec<String> = members.iter().map(|i| files[*i].path.clone()).collect();
            paths.sort();
            PlannedLayer {
                index,
                files: paths,
                bytes: sizes[index],
            }
        })
        .collect();
    let unique_bytes = estimated_unique_bytes(files);
    let invalidated_layers: BTreeSet<usize> = files
        .iter()
        .filter(|f| f.churn > 0.0)
        .flat_map(|f| {
            let idx = layers
                .iter()
                .position(|l| l.files.binary_search(&f.path).is_ok())
                .unwrap_or(0);
            idx..layers.len()
        })
        .collect();
    let invalidation = invalidated_layers.iter().map(|i| layers[*i].bytes).sum();
    let manifest_layer_bytes = input.manifest.layers.iter().map(|l| l.size).sum();
    Ok(Layout {
        metrics: Metrics {
            unique_bytes,
            repeat_pull_bytes: unique_bytes.saturating_mul(input.repeat_pulls),
            layer_count: layers.len(),
            cache_invalidation_bytes: invalidation,
            manifest_layer_bytes,
        },
        layers,
    })
}
fn estimated_unique_bytes(files: &[FileMetadata]) -> u64 {
    let mut known = BTreeMap::<&str, u64>::new();
    let mut unknown_digest = 0u64;
    for f in files {
        if let Some(digest) = &f.digest {
            known.entry(digest).or_insert(f.size);
        } else {
            unknown_digest = unknown_digest.saturating_add(f.size);
        }
    }
    known
        .values()
        .copied()
        .sum::<u64>()
        .saturating_add(unknown_digest)
}
fn priority(f: &FileMetadata, w: &Weights) -> f64 {
    w.churn * f.churn - w.reuse * f.reuse + w.size * (f.size as f64 / (u64::MAX as f64))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Input {
        let d = |ch: char| format!("sha256:{}", ch.to_string().repeat(64));
        Input {
            manifest: Manifest {
                schema_version: 2,
                media_type: OCI_MANIFEST.into(),
                config: Descriptor {
                    media_type: "application/vnd.oci.image.config.v1+json".into(),
                    digest: d('a'),
                    size: 10,
                },
                layers: vec![
                    Descriptor {
                        media_type: OCI_LAYER.into(),
                        digest: d('b'),
                        size: 100,
                    },
                    Descriptor {
                        media_type: OCI_LAYER.into(),
                        digest: d('c'),
                        size: 50,
                    },
                ],
            },
            files: vec![
                FileMetadata {
                    path: "stable/a".into(),
                    size: 20,
                    layer: Some(0),
                    digest: Some(d('d')),
                    churn: 0.0,
                    reuse: 1.0,
                    after: vec![],
                },
                FileMetadata {
                    path: "app/b".into(),
                    size: 30,
                    layer: Some(1),
                    digest: Some(d('e')),
                    churn: 1.0,
                    reuse: 0.0,
                    after: vec!["stable/a".into()],
                },
            ],
            repeat_pulls: 2,
        }
    }
    #[test]
    fn planning_is_deterministic_and_conserves_file_bytes() {
        let input = sample();
        let a = plan(&input, &Options::default(), &Limits::default()).unwrap();
        let b = plan(&input, &Options::default(), &Limits::default()).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert_eq!(a.proposed.layers.iter().map(|l| l.bytes).sum::<u64>(), 50);
        assert_eq!(a.proposed.metrics.unique_bytes, 50);
        assert_eq!(a.proposed.metrics.repeat_pull_bytes, 100);
    }
    #[test]
    fn rejects_bad_descriptor_missing_relationship_and_limits() {
        let mut input = sample();
        input.manifest.layers[0].digest = "sha256:abc".into();
        assert!(validate(&input, &Limits::default())
            .unwrap_err()
            .contains("digest"));
        let mut input = sample();
        input.files[0].layer = Some(9);
        assert!(validate(&input, &Limits::default())
            .unwrap_err()
            .contains("missing layer"));
        let input = sample();
        let limits = Limits {
            max_input_bytes: 4,
            ..Limits::default()
        };
        assert!(
            read_input(serde_json::to_vec(&input).unwrap().as_slice(), &limits)
                .unwrap_err()
                .contains("limit")
        );
    }
    #[test]
    fn rejects_order_cycle_and_deduplicates_only_known_content() {
        let mut input = sample();
        input.files[0].after = vec!["app/b".into()];
        assert!(plan(&input, &Options::default(), &Limits::default())
            .unwrap_err()
            .contains("cycle"));
        let mut input = sample();
        input.files[1].digest = input.files[0].digest.clone();
        let report = plan(&input, &Options::default(), &Limits::default()).unwrap();
        assert_eq!(report.proposed.metrics.unique_bytes, 20);
    }
}
