//! Capability-scoped host for WebAssembly Component Model tools.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;
use wasmtime::{
    component::{Component, Linker},
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
};
use wasmtime_wasi::{IoView, WasiCtx, WasiCtxBuilder, WasiView};

struct FixedWallClock;

impl wasmtime_wasi::HostWallClock for FixedWallClock {
    fn resolution(&self) -> Duration {
        Duration::from_secs(1)
    }

    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CapabilityManifest {
    #[serde(default)]
    pub filesystem: Vec<FsGrant>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub network: Vec<NetworkGrant>,
    /// Permission to read host wall-clock time. Unset grants return a fixed epoch through WASI.
    #[serde(default)]
    pub clock: bool,
    /// Namespaces that a component may access through mediated key-value calls.
    #[serde(default)]
    pub key_value: BTreeMap<String, KeyValueGrant>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyValueGrant {
    pub max_value_bytes: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsGrant {
    pub guest_path: String,
    pub host_path: PathBuf,
    #[serde(default)]
    pub writable: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkGrant {
    pub host: String,
    pub ports: Vec<u16>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub wall_clock_ms: u64,
    /// Maximum bytes accepted or returned by an individual mediated host call.
    #[serde(default = "default_call_bytes")]
    pub max_call_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 10_000_000,
            memory_bytes: 64 * 1024 * 1024,
            wall_clock_ms: 5_000,
            max_call_bytes: 64 * 1024,
        }
    }
}

const fn default_call_bytes() -> usize {
    64 * 1024
}

/// A host operation requested by a component. These operations are authorized
/// independently of WASI and produce one audit record each.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum HostCall {
    FilesystemRead {
        path: String,
        max_bytes: usize,
    },
    FilesystemWrite {
        path: String,
        bytes: usize,
    },
    ClockNow,
    KeyValueGet {
        namespace: String,
        key: String,
    },
    KeyValuePut {
        namespace: String,
        key: String,
        value_bytes: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionRecord {
    pub sequence: u64,
    pub call: HostCall,
    pub allowed: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InvocationResult {
    pub output: String,
    pub decisions: Vec<DecisionRecord>,
}

/// Stateful deny-by-default authorizer with an ordered, serializable audit log.
pub struct HostCallAuthorizer<'a> {
    manifest: &'a CapabilityManifest,
    limits: &'a Limits,
    decisions: Vec<DecisionRecord>,
}

impl<'a> HostCallAuthorizer<'a> {
    pub fn new(manifest: &'a CapabilityManifest, limits: &'a Limits) -> Self {
        Self {
            manifest,
            limits,
            decisions: Vec::new(),
        }
    }

    pub fn authorize(&mut self, call: HostCall) -> &DecisionRecord {
        let (allowed, reason) = self.decide(&call);
        self.decisions.push(DecisionRecord {
            sequence: self.decisions.len() as u64,
            call,
            allowed,
            reason,
        });
        self.decisions.last().expect("decision was just appended")
    }

    pub fn decisions(&self) -> &[DecisionRecord] {
        &self.decisions
    }

    fn decide(&self, call: &HostCall) -> (bool, String) {
        match call {
            HostCall::FilesystemRead { path, .. } | HostCall::FilesystemWrite { path, .. } => {
                let write = matches!(call, HostCall::FilesystemWrite { .. });
                let normalized = match normalize_guest_path(path) {
                    Some(path) => path,
                    None => return (false, "path is not a normalized absolute guest path".into()),
                };
                if normalized.len() > self.limits.max_call_bytes {
                    return (false, "host-call byte limit exceeded".into());
                }
                let grant = self.manifest.filesystem.iter().find(|grant| {
                    normalize_guest_path(&grant.guest_path).is_some_and(|root| {
                        root == "/"
                            || normalized == root
                            || normalized
                                .strip_prefix(&root)
                                .is_some_and(|suffix| suffix.starts_with('/'))
                    })
                });
                match grant {
                    Some(grant) if write && !grant.writable => {
                        (false, "filesystem grant is read-only".into())
                    }
                    Some(_) => match call {
                        HostCall::FilesystemRead { max_bytes, .. }
                            if *max_bytes > self.limits.max_call_bytes =>
                        {
                            (false, "host-call byte limit exceeded".into())
                        }
                        HostCall::FilesystemWrite { bytes, .. }
                            if *bytes > self.limits.max_call_bytes =>
                        {
                            (false, "host-call byte limit exceeded".into())
                        }
                        _ => (true, "filesystem path is within an explicit grant".into()),
                    },
                    None => (
                        false,
                        "filesystem path is outside all explicit grants".into(),
                    ),
                }
            }
            HostCall::ClockNow => {
                if self.manifest.clock {
                    (true, "clock capability granted".into())
                } else {
                    (false, "clock capability not granted".into())
                }
            }
            HostCall::KeyValueGet { namespace, key } => {
                if key.len() > self.limits.max_call_bytes
                    || namespace.len() > self.limits.max_call_bytes
                {
                    (false, "host-call byte limit exceeded".into())
                } else if self.manifest.key_value.contains_key(namespace) {
                    (true, "key-value namespace granted".into())
                } else {
                    (false, "key-value namespace not granted".into())
                }
            }
            HostCall::KeyValuePut {
                namespace,
                key,
                value_bytes,
            } => {
                if key.len() > self.limits.max_call_bytes
                    || namespace.len() > self.limits.max_call_bytes
                    || *value_bytes > self.limits.max_call_bytes
                {
                    (false, "host-call byte limit exceeded".into())
                } else {
                    match self.manifest.key_value.get(namespace) {
                        Some(grant) if *value_bytes <= grant.max_value_bytes => {
                            (true, "key-value namespace and value size granted".into())
                        }
                        Some(_) => (false, "key-value value-size limit exceeded".into()),
                        None => (false, "key-value namespace not granted".into()),
                    }
                }
            }
        }
    }
}

fn normalize_guest_path(path: &str) -> Option<String> {
    if !path.starts_with('/')
        || path.contains('\0')
        || (path != "/"
            && path[1..]
                .split('/')
                .any(|component| component.is_empty() || component == "." || component == ".."))
    {
        return None;
    }
    let normalized = path.trim_end_matches('/');
    Some(if normalized.is_empty() {
        "/".into()
    } else {
        normalized.into()
    })
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Failure {
    FuelExhausted,
    MemoryLimit,
    Timeout,
    Trap { message: String },
    InvalidInput { message: String },
    CapabilityDenied { capability: String },
    Runtime { message: String },
}
#[derive(Debug, Error)]
#[error("{0:?}")]
pub struct HostError(pub Failure);

pub struct HostState<'a> {
    wasi: WasiCtx,
    table: wasmtime::component::ResourceTable,
    limits: StoreLimits,
    authorizer: HostCallAuthorizer<'a>,
    key_value: BTreeMap<(String, String), String>,
}
impl IoView for HostState<'_> {
    fn table(&mut self) -> &mut wasmtime::component::ResourceTable {
        &mut self.table
    }
}
impl WasiView for HostState<'_> {
    fn ctx(&mut self) -> &mut WasiCtx {
        &mut self.wasi
    }
}

/// Creates a runtime with fuel metering and bounded linear memory. WASI preopens,
/// environment and network are only installed from explicit manifest grants.
pub fn invoke(
    component_path: &Path,
    manifest: &CapabilityManifest,
    limits: &Limits,
    input: &str,
) -> Result<InvocationResult, Failure> {
    const MAX_INPUT_BYTES: usize = 1024 * 1024;
    if input.len() > MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput {
            message: format!("input exceeds the {MAX_INPUT_BYTES}-byte limit"),
        });
    }
    // Parse and canonicalize the request before loading an untrusted module. This
    // keeps malformed requests from consuming compilation or instantiation work.
    let input =
        serde_json::from_str::<serde_json::Value>(input).map_err(|e| Failure::InvalidInput {
            message: e.to_string(),
        })?;
    // Network grants are rejected because this host has no mediated transport.
    if !manifest.network.is_empty() {
        return Err(Failure::CapabilityDenied {
            capability: "network grants require a mediated transport".into(),
        });
    }
    for (key, value) in &manifest.environment {
        if key.is_empty()
            || key.contains('=')
            || key.contains('\0')
            || value.contains('\0')
            || key.starts_with("WASI_")
        {
            return Err(Failure::InvalidInput {
                message: format!("invalid environment variable name: {key:?}"),
            });
        }
    }
    for namespace in manifest.key_value.keys() {
        if namespace.is_empty() || namespace.contains('\0') {
            return Err(Failure::InvalidInput {
                message: "key-value namespace must be non-empty and contain no NUL".into(),
            });
        }
    }
    if limits.fuel == 0
        || limits.memory_bytes == 0
        || limits.wall_clock_ms == 0
        || limits.max_call_bytes == 0
    {
        return Err(Failure::InvalidInput {
            message:
                "fuel, memory_bytes, wall_clock_ms, and max_call_bytes must be greater than zero"
                    .into(),
        });
    }
    for grant in &manifest.filesystem {
        if normalize_guest_path(&grant.guest_path).is_none() {
            return Err(Failure::InvalidInput {
                message: format!(
                    "guest filesystem path must be a normalized absolute path: {}",
                    grant.guest_path
                ),
            });
        }
        let host_path =
            std::fs::canonicalize(&grant.host_path).map_err(|e| Failure::CapabilityDenied {
                capability: format!("filesystem:{} ({e})", grant.host_path.display()),
            })?;
        let metadata = std::fs::metadata(&host_path).map_err(|e| Failure::CapabilityDenied {
            capability: format!("filesystem:{} ({e})", grant.host_path.display()),
        })?;
        if !metadata.is_dir() {
            return Err(Failure::CapabilityDenied {
                capability: format!(
                    "filesystem grant is not a directory: {}",
                    grant.host_path.display()
                ),
            });
        }
    }
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .consume_fuel(true)
        .epoch_interruption(true);
    let engine = Engine::new(&config).map_err(runtime)?;
    let component = Component::from_file(&engine, component_path).map_err(runtime)?;
    let mut wasi = WasiCtxBuilder::new();
    if !manifest.clock {
        // WASI requires clocks to be present in its linker. A fixed wall clock
        // keeps those imports deterministic while withholding host time.
        wasi.wall_clock(FixedWallClock);
    }
    for (key, value) in &manifest.environment {
        wasi.env(key, value);
    }
    for grant in &manifest.filesystem {
        let host_path =
            std::fs::canonicalize(&grant.host_path).map_err(|e| Failure::CapabilityDenied {
                capability: format!("filesystem:{} ({e})", grant.host_path.display()),
            })?;
        wasi.preopened_dir(
            &host_path,
            &grant.guest_path,
            if grant.writable {
                wasmtime_wasi::DirPerms::all()
            } else {
                wasmtime_wasi::DirPerms::READ
            },
            if grant.writable {
                wasmtime_wasi::FilePerms::all()
            } else {
                wasmtime_wasi::FilePerms::READ
            },
        )
        .map_err(runtime)?;
    }
    // The default WasiCtx has no network permissions. Network policy cannot be
    // requested until this host supplies an explicitly mediated transport.
    let wasi = wasi.build();
    let store_limits = StoreLimitsBuilder::new()
        .memory_size(limits.memory_bytes)
        .build();
    let mut store = Store::new(
        &engine,
        HostState {
            wasi,
            table: Default::default(),
            limits: store_limits,
            authorizer: HostCallAuthorizer::new(manifest, limits),
            key_value: BTreeMap::new(),
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(limits.fuel).map_err(runtime)?;
    store.set_epoch_deadline(1);
    let mut linker: Linker<HostState<'_>> = Linker::new(&engine);
    wasmtime_wasi::add_to_linker_sync(&mut linker).map_err(runtime)?;
    let mut root = linker.root();
    let mut kv = root.instance("kv").map_err(runtime)?;
    kv.func_wrap("get", |mut store, (namespace, key): (String, String)| {
        let call = HostCall::KeyValueGet {
            namespace: namespace.clone(),
            key: key.clone(),
        };
        let decision = store.data_mut().authorizer.authorize(call).clone();
        if !decision.allowed {
            return Err(anyhow::anyhow!("capability denied: {}", decision.reason));
        }
        let value = store
            .data()
            .key_value
            .get(&(namespace, key))
            .cloned()
            .unwrap_or_default();
        Ok((value,))
    })
    .map_err(runtime)?;
    kv.func_wrap(
        "put",
        |mut store, (namespace, key, value): (String, String, String)| {
            let call = HostCall::KeyValuePut {
                namespace: namespace.clone(),
                key: key.clone(),
                value_bytes: value.len(),
            };
            let decision = store.data_mut().authorizer.authorize(call).clone();
            if !decision.allowed {
                return Err(anyhow::anyhow!("capability denied: {}", decision.reason));
            }
            store.data_mut().key_value.insert((namespace, key), value);
            Ok(())
        },
    )
    .map_err(runtime)?;
    let encoded = serde_json::to_string(&input).map_err(runtime)?;
    // Include instantiation and guest start functions in the same hard deadline.
    let deadline_engine = engine.clone();
    let deadline = Duration::from_millis(limits.wall_clock_ms);
    std::thread::scope(|scope| {
        let (cancel_timer, timer_cancelled) = std::sync::mpsc::channel();
        let timed_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let timer_timed_out = std::sync::Arc::clone(&timed_out);
        let deadline_thread = scope.spawn(move || {
            if timer_cancelled.recv_timeout(deadline).is_err() {
                timer_timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                deadline_engine.increment_epoch();
            }
        });
        let result = (|| {
            let instance = linker
                .instantiate(&mut store, &component)
                .map_err(classify)?;
            let func = instance
                .get_typed_func::<(String,), (String,)>(&mut store, "run")
                .map_err(runtime)?;
            let result = func.call(&mut store, (encoded,)).map_err(classify)?;
            func.post_return(&mut store).map_err(classify)?;
            serde_json::from_str::<serde_json::Value>(&result.0).map_err(|e| {
                Failure::InvalidInput {
                    message: format!("component returned invalid JSON: {e}"),
                }
            })?;
            Ok(InvocationResult {
                output: result.0,
                decisions: store.data().authorizer.decisions().to_vec(),
            })
        })();
        let _ = cancel_timer.send(());
        let _ = deadline_thread.join();
        if timed_out.load(std::sync::atomic::Ordering::SeqCst) {
            Err(Failure::Timeout)
        } else {
            result
        }
    })
}
fn runtime(error: impl std::fmt::Display) -> Failure {
    Failure::Runtime {
        message: error.to_string(),
    }
}
fn classify(error: impl std::fmt::Display) -> Failure {
    let message = error.to_string();
    let lower = message.to_lowercase();
    if lower.contains("fuel")
        && (lower.contains("consum") || lower.contains("limit") || lower.contains("out of"))
    {
        Failure::FuelExhausted
    } else if lower.contains("memory")
        || lower.contains("resource limit")
        || lower.contains("instance limiter")
    {
        Failure::MemoryLimit
    } else if lower.contains("epoch") || lower.contains("interrupt") || lower.contains("deadline") {
        Failure::Timeout
    } else {
        Failure::Trap { message }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_is_denied_before_component_loading() {
        let manifest = CapabilityManifest {
            network: vec![NetworkGrant {
                host: "example.invalid".into(),
                ports: vec![443],
            }],
            ..Default::default()
        };
        let error = invoke(
            Path::new("missing.component.wasm"),
            &manifest,
            &Limits::default(),
            "{}",
        )
        .unwrap_err();
        assert_eq!(
            error,
            Failure::CapabilityDenied {
                capability: "network grants require a mediated transport".into(),
            }
        );
    }

    #[test]
    fn filesystem_grants_require_absolute_guest_paths_and_host_directories() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut manifest = CapabilityManifest {
            filesystem: vec![FsGrant {
                guest_path: "relative".into(),
                host_path: file.path().to_path_buf(),
                writable: false,
            }],
            ..Default::default()
        };
        assert!(matches!(
            invoke(
                Path::new("missing.component.wasm"),
                &manifest,
                &Limits::default(),
                "{}"
            ),
            Err(Failure::InvalidInput { .. })
        ));

        manifest.filesystem[0].guest_path = "/data".into();
        assert!(matches!(
            invoke(
                Path::new("missing.component.wasm"),
                &manifest,
                &Limits::default(),
                "{}"
            ),
            Err(Failure::CapabilityDenied { .. })
        ));
    }

    #[test]
    fn malformed_json_is_rejected_before_component_loading() {
        let error = invoke(
            Path::new("missing.component.wasm"),
            &CapabilityManifest::default(),
            &Limits::default(),
            "{",
        )
        .unwrap_err();
        assert!(matches!(error, Failure::InvalidInput { .. }));
    }

    #[test]
    fn limits_must_be_positive() {
        let error = invoke(
            Path::new("missing.component.wasm"),
            &CapabilityManifest::default(),
            &Limits {
                fuel: 0,
                ..Limits::default()
            },
            "{}",
        )
        .unwrap_err();
        assert!(matches!(error, Failure::InvalidInput { .. }));
    }

    #[test]
    fn host_calls_are_scoped_bounded_and_audited_in_order() {
        let manifest = CapabilityManifest {
            filesystem: vec![FsGrant {
                guest_path: "/data".into(),
                host_path: PathBuf::from("/tmp"),
                writable: false,
            }],
            clock: true,
            key_value: BTreeMap::from([("settings".into(), KeyValueGrant { max_value_bytes: 8 })]),
            ..Default::default()
        };
        let limits = Limits {
            max_call_bytes: 16,
            ..Limits::default()
        };
        let mut authorizer = HostCallAuthorizer::new(&manifest, &limits);
        assert!(
            authorizer
                .authorize(HostCall::FilesystemRead {
                    path: "/data/config".into(),
                    max_bytes: 8,
                })
                .allowed
        );
        assert!(
            !authorizer
                .authorize(HostCall::FilesystemRead {
                    path: "/data/config".into(),
                    max_bytes: 17,
                })
                .allowed
        );
        assert!(
            !authorizer
                .authorize(HostCall::FilesystemRead {
                    path: "/database/config".into(),
                    max_bytes: 8,
                })
                .allowed
        );
        assert!(
            !authorizer
                .authorize(HostCall::FilesystemWrite {
                    path: "/data/config".into(),
                    bytes: 1
                })
                .allowed
        );
        assert!(authorizer.authorize(HostCall::ClockNow).allowed);
        assert!(
            !authorizer
                .authorize(HostCall::KeyValuePut {
                    namespace: "settings".into(),
                    key: "theme".into(),
                    value_bytes: 9,
                })
                .allowed
        );
        assert_eq!(
            authorizer
                .decisions()
                .iter()
                .map(|record| record.sequence)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn host_calls_reject_path_traversal_and_ungranted_namespaces() {
        let manifest = CapabilityManifest::default();
        let limits = Limits::default();
        let mut authorizer = HostCallAuthorizer::new(&manifest, &limits);
        assert!(
            !authorizer
                .authorize(HostCall::FilesystemRead {
                    path: "/data/../secret".into(),
                    max_bytes: 8,
                })
                .allowed
        );
        assert!(
            !authorizer
                .authorize(HostCall::FilesystemRead {
                    path: "/data//secret".into(),
                    max_bytes: 8,
                })
                .allowed
        );
        assert!(!authorizer.authorize(HostCall::ClockNow).allowed);
        assert!(
            !authorizer
                .authorize(HostCall::KeyValueGet {
                    namespace: "private".into(),
                    key: "x".into(),
                })
                .allowed
        );
        assert!(authorizer.decisions().iter().all(|record| !record.allowed));
    }
}
