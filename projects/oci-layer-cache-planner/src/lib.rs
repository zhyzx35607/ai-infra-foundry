use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_MAX_BUILDS: usize = 10_000;
pub const DEFAULT_MAX_LAYERS_PER_BUILD: usize = 10_000;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_builds: usize,
    pub max_layers_per_build: usize,
    pub max_workers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
            max_builds: DEFAULT_MAX_BUILDS,
            max_layers_per_build: DEFAULT_MAX_LAYERS_PER_BUILD,
            max_workers: 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EvictionPolicy {
    #[default]
    Lru,
    Fifo,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerConfig {
    pub id: String,
    pub capacity_bytes: u64,
    #[serde(default)]
    pub policy: EvictionPolicy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub digest: String,
    #[serde(alias = "size")]
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub id: String,
    pub worker: String,
    pub layers: Vec<Layer>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub workers: Vec<WorkerConfig>,
    pub builds: Vec<Build>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct BuildResult {
    pub id: String,
    pub worker: String,
    pub hits: u64,
    pub misses: u64,
    pub remote_transfers: u64,
    pub bytes_rebuilt: u64,
    pub bytes_fetched: u64,
    pub bytes_transferred: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub builds: Vec<BuildResult>,
    pub hits: u64,
    pub misses: u64,
    pub remote_transfers: u64,
    pub bytes_rebuilt: u64,
    pub bytes_fetched: u64,
    pub bytes_transferred: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PolicyComparison {
    pub policy: EvictionPolicy,
    pub report: Report,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OciManifest {
    schema_version: u32,
    #[serde(default)]
    media_type: String,
    #[serde(default)]
    config: Option<OciDescriptor>,
    layers: Vec<OciDescriptor>,
}

#[derive(Clone, Deserialize)]
struct OciDescriptor {
    #[serde(default)]
    #[serde(rename = "mediaType")]
    _media_type: String,
    digest: String,
    size: u64,
}

/// Parses a scenario JSON document and enforces resource and identity bounds.
pub fn parse_scenario(input: &[u8], limits: &Limits) -> Result<Scenario, String> {
    if input.len() > limits.max_input_bytes {
        return Err("scenario exceeds configured input byte limit".into());
    }
    let scenario: Scenario =
        serde_json::from_slice(input).map_err(|error| format!("scenario JSON: {error}"))?;
    validate_scenario(&scenario, limits)?;
    Ok(scenario)
}

/// Parses a standard OCI image manifest into ordered layer descriptors.
pub fn parse_oci_manifest(
    input: &[u8],
    max_bytes: usize,
    max_layers: usize,
) -> Result<Vec<Layer>, String> {
    if input.len() > max_bytes {
        return Err("OCI manifest exceeds configured byte limit".into());
    }
    let manifest: OciManifest =
        serde_json::from_slice(input).map_err(|error| format!("OCI manifest JSON: {error}"))?;
    if manifest.schema_version != 2 {
        return Err("OCI manifest requires schemaVersion 2".into());
    }
    if !manifest.media_type.is_empty()
        && manifest.media_type != "application/vnd.oci.image.manifest.v1+json"
    {
        return Err("unsupported OCI manifest media type".into());
    }
    let config = manifest
        .config
        .ok_or_else(|| "OCI manifest requires a config descriptor".to_string())?;
    validate_digest(&config.digest)?;
    if manifest.layers.len() > max_layers {
        return Err("OCI manifest exceeds configured layer limit".into());
    }
    manifest
        .layers
        .into_iter()
        .map(|descriptor| {
            validate_digest(&descriptor.digest)?;
            Ok(Layer {
                digest: descriptor.digest,
                size_bytes: descriptor.size,
            })
        })
        .collect()
}

fn validate_scenario(scenario: &Scenario, limits: &Limits) -> Result<(), String> {
    if scenario.workers.is_empty() || scenario.workers.len() > limits.max_workers {
        return Err("worker count must be within configured nonzero limit".into());
    }
    if scenario.builds.len() > limits.max_builds {
        return Err("build count exceeds configured limit".into());
    }
    let mut workers = BTreeSet::new();
    for worker in &scenario.workers {
        if worker.id.trim().is_empty() || !workers.insert(worker.id.as_str()) {
            return Err(format!("worker id is empty or duplicated: {:?}", worker.id));
        }
    }
    let mut builds = BTreeSet::new();
    let mut sizes = BTreeMap::<&str, u64>::new();
    for build in &scenario.builds {
        if build.id.trim().is_empty() || !builds.insert(build.id.as_str()) {
            return Err(format!("build id is empty or duplicated: {:?}", build.id));
        }
        if !workers.contains(build.worker.as_str()) {
            return Err(format!(
                "build {} references unknown worker {}",
                build.id, build.worker
            ));
        }
        if build.layers.len() > limits.max_layers_per_build {
            return Err(format!("build {} exceeds configured layer limit", build.id));
        }
        for layer in &build.layers {
            validate_digest(&layer.digest)?;
            if let Some(previous) = sizes.insert(&layer.digest, layer.size_bytes) {
                if previous != layer.size_bytes {
                    return Err(format!("digest {} has conflicting sizes", layer.digest));
                }
            }
        }
    }
    Ok(())
}

fn validate_digest(digest: &str) -> Result<(), String> {
    let (algorithm, encoded) = digest
        .split_once(':')
        .ok_or_else(|| format!("invalid layer digest {digest:?}"))?;
    let valid = match algorithm {
        "sha256" => encoded.len() == 64,
        "sha384" => encoded.len() == 96,
        "sha512" => encoded.len() == 128,
        _ => false,
    };
    if !valid || !encoded.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("invalid layer digest {digest:?}"));
    }
    Ok(())
}

#[derive(Clone)]
struct CachedLayer {
    size: u64,
    inserted_at: u64,
    used_at: u64,
}

#[derive(Default)]
struct WorkerCache {
    layers: BTreeMap<String, CachedLayer>,
    used_bytes: u64,
}

/// Replays builds in input order using each worker's configured cache policy.
pub fn replay(scenario: &Scenario) -> Result<Report, String> {
    validate_scenario(scenario, &Limits::default())?;
    replay_with_policy(scenario, None)
}

/// Compares FIFO and LRU while preserving worker capacities and placement.
pub fn compare_policies(scenario: &Scenario) -> Result<Vec<PolicyComparison>, String> {
    validate_scenario(scenario, &Limits::default())?;
    [EvictionPolicy::Fifo, EvictionPolicy::Lru]
        .into_iter()
        .map(|policy| {
            replay_with_policy(scenario, Some(policy))
                .map(|report| PolicyComparison { policy, report })
        })
        .collect()
}

fn replay_with_policy(
    scenario: &Scenario,
    override_policy: Option<EvictionPolicy>,
) -> Result<Report, String> {
    let configs: BTreeMap<&str, &WorkerConfig> = scenario
        .workers
        .iter()
        .map(|worker| (worker.id.as_str(), worker))
        .collect();
    let mut caches = BTreeMap::<String, WorkerCache>::new();
    let mut results = Vec::with_capacity(scenario.builds.len());
    let (
        mut hits,
        mut misses,
        mut remote_transfers,
        mut bytes_rebuilt,
        mut bytes_fetched,
        mut bytes_transferred,
    ) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut tick = 0u64;

    for build in &scenario.builds {
        let config = configs
            .get(build.worker.as_str())
            .expect("validated worker");
        let policy = override_policy.unwrap_or(config.policy);
        let (
            mut build_hits,
            mut build_misses,
            mut build_remote,
            mut build_rebuilt,
            mut build_fetched,
            mut build_transferred,
        ) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
        for layer in &build.layers {
            tick = tick.checked_add(1).ok_or("replay event counter overflow")?;
            let local_hit = caches
                .get_mut(&build.worker)
                .and_then(|cache| cache.layers.get_mut(&layer.digest))
                .map(|entry| entry.used_at = tick)
                .is_some();
            if local_hit {
                hits += 1;
                build_hits += 1;
                continue;
            }

            misses += 1;
            build_misses += 1;
            let remote_exists = caches.iter().any(|(worker_id, cache)| {
                worker_id != &build.worker && cache.layers.contains_key(&layer.digest)
            });
            if remote_exists {
                remote_transfers += 1;
                build_remote += 1;
            } else {
                bytes_rebuilt = bytes_rebuilt
                    .checked_add(layer.size_bytes)
                    .ok_or("rebuilt byte counter overflow")?;
                build_rebuilt = build_rebuilt
                    .checked_add(layer.size_bytes)
                    .ok_or("rebuilt byte counter overflow")?;
                bytes_fetched = bytes_fetched
                    .checked_add(layer.size_bytes)
                    .ok_or("fetched byte counter overflow")?;
                build_fetched = build_fetched
                    .checked_add(layer.size_bytes)
                    .ok_or("fetched byte counter overflow")?;
            }
            bytes_transferred = bytes_transferred
                .checked_add(layer.size_bytes)
                .ok_or("transfer byte counter overflow")?;
            build_transferred = build_transferred
                .checked_add(layer.size_bytes)
                .ok_or("transfer byte counter overflow")?;
            let local = caches.entry(build.worker.clone()).or_default();
            insert_layer(
                local,
                config.capacity_bytes,
                policy,
                &layer.digest,
                layer.size_bytes,
                tick,
            );
        }
        results.push(BuildResult {
            id: build.id.clone(),
            worker: build.worker.clone(),
            hits: build_hits,
            misses: build_misses,
            remote_transfers: build_remote,
            bytes_rebuilt: build_rebuilt,
            bytes_fetched: build_fetched,
            bytes_transferred: build_transferred,
        });
    }
    Ok(Report {
        builds: results,
        hits,
        misses,
        remote_transfers,
        bytes_rebuilt,
        bytes_fetched,
        bytes_transferred,
    })
}

fn insert_layer(
    cache: &mut WorkerCache,
    capacity: u64,
    policy: EvictionPolicy,
    digest: &str,
    size: u64,
    tick: u64,
) {
    if size > capacity || capacity == 0 {
        return;
    }
    while cache.used_bytes.saturating_add(size) > capacity {
        let victim = cache
            .layers
            .iter()
            .min_by_key(|(digest, entry)| {
                let recency = match policy {
                    EvictionPolicy::Lru => entry.used_at,
                    EvictionPolicy::Fifo => entry.inserted_at,
                };
                (recency, *digest)
            })
            .map(|(digest, _)| digest.clone());
        let Some(victim) = victim else { break };
        if let Some(entry) = cache.layers.remove(&victim) {
            cache.used_bytes -= entry.size;
        }
    }
    cache.used_bytes += size;
    cache.layers.insert(
        digest.to_string(),
        CachedLayer {
            size,
            inserted_at: tick,
            used_at: tick,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(ch: char) -> String {
        format!("sha256:{}", ch.to_string().repeat(64))
    }
    fn layer(ch: char, size_bytes: u64) -> Layer {
        Layer {
            digest: digest(ch),
            size_bytes,
        }
    }

    #[test]
    fn replay_counts_local_hits_remote_transfers_and_eviction() {
        let scenario = Scenario {
            workers: vec![
                WorkerConfig {
                    id: "a".into(),
                    capacity_bytes: 10,
                    policy: EvictionPolicy::Lru,
                },
                WorkerConfig {
                    id: "b".into(),
                    capacity_bytes: 10,
                    policy: EvictionPolicy::Lru,
                },
            ],
            builds: vec![
                Build {
                    id: "one".into(),
                    worker: "a".into(),
                    layers: vec![layer('a', 6), layer('b', 5)],
                },
                Build {
                    id: "two".into(),
                    worker: "a".into(),
                    layers: vec![layer('b', 5)],
                },
                Build {
                    id: "three".into(),
                    worker: "b".into(),
                    layers: vec![layer('b', 5)],
                },
            ],
        };
        let report = replay(&scenario).unwrap();
        assert_eq!(
            (report.hits, report.misses, report.remote_transfers),
            (1, 3, 1)
        );
        assert_eq!(
            (
                report.bytes_rebuilt,
                report.bytes_fetched,
                report.bytes_transferred
            ),
            (11, 11, 16)
        );
    }

    #[test]
    fn parser_is_bounded_and_rejects_conflicting_digest_sizes() {
        let text = format!(
            r#"{{"workers":[{{"id":"w","capacity_bytes":10}}],"builds":[{{"id":"a","worker":"w","layers":[{{"digest":"{}","size_bytes":2}},{{"digest":"{}","size_bytes":3}}]}}]}}"#,
            digest('a'),
            digest('a')
        );
        assert!(parse_scenario(text.as_bytes(), &Limits::default())
            .unwrap_err()
            .contains("conflicting sizes"));
        assert!(parse_scenario(
            text.as_bytes(),
            &Limits {
                max_input_bytes: 1,
                ..Limits::default()
            }
        )
        .unwrap_err()
        .contains("byte limit"));
    }

    #[test]
    fn parses_ordered_oci_manifest_layers() {
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":1}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":7}},{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":9}}]}}"#,
            digest('c'),
            digest('a'),
            digest('b')
        );
        let layers = parse_oci_manifest(manifest.as_bytes(), 4096, 3).unwrap();
        assert_eq!(
            layers
                .iter()
                .map(|layer| layer.size_bytes)
                .collect::<Vec<_>>(),
            vec![7, 9]
        );
    }
}
