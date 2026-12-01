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
use wasmtime_wasi::p2::{IoView, WasiCtxView};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiView};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CapabilityManifest {
    #[serde(default)]
    pub filesystem: Vec<FsGrant>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub network: Vec<NetworkGrant>,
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
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 10_000_000,
            memory_bytes: 64 * 1024 * 1024,
            wall_clock_ms: 5_000,
        }
    }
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
#[error("{0}")]
pub struct HostError(pub Failure);

pub struct HostState {
    wasi: WasiCtx,
    table: wasmtime::component::ResourceTable,
    limits: StoreLimits,
}
impl IoView for HostState {
    fn table(&mut self) -> &mut wasmtime::component::ResourceTable {
        &mut self.table
    }
    fn ctx(&mut self) -> &mut WasiCtx {
        &mut self.wasi
    }
}
impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Creates a runtime with fuel metering and bounded linear memory. WASI preopens,
/// environment and network are only installed from explicit manifest grants.
pub fn invoke(
    component_path: &Path,
    manifest: &CapabilityManifest,
    limits: &Limits,
    input: &str,
) -> Result<String, Failure> {
    // Parse and canonicalize the request before loading an untrusted module. This
    // keeps malformed requests from consuming compilation or instantiation work.
    let input =
        serde_json::from_str::<serde_json::Value>(input).map_err(|e| Failure::InvalidInput {
            message: e.to_string(),
        })?;
    // Socket imports are never linked. Network grants must not silently suggest
    // that they are enforced by this host until a mediated transport exists.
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
    if limits.fuel == 0 || limits.memory_bytes == 0 || limits.wall_clock_ms == 0 {
        return Err(Failure::InvalidInput {
            message: "fuel, memory_bytes, and wall_clock_ms must be greater than zero".into(),
        });
    }
    for grant in &manifest.filesystem {
        let guest = Path::new(&grant.guest_path);
        if !guest.is_absolute()
            || grant.guest_path.contains('\0')
            || guest
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(Failure::InvalidInput {
                message: format!(
                    "guest filesystem path must be absolute: {}",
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
    for (key, value) in &manifest.environment {
        wasi.env(key, value);
    }
    for grant in &manifest.filesystem {
        let dir = std::fs::File::open(&grant.host_path).map_err(|e| Failure::CapabilityDenied {
            capability: format!("filesystem:{} ({e})", grant.host_path.display()),
        })?;
        wasi.preopened_dir(
            dir,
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
    // Outbound sockets are intentionally absent: grants are policy metadata until
    // the caller supplies an explicitly mediated network transport.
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
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(limits.fuel).map_err(runtime)?;
    store.set_epoch_deadline(1);
    let linker = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&linker).map_err(runtime)?;
    let mut linker = linker;
    let instance = linker
        .instantiate(&mut store, &component)
        .map_err(classify)?;
    let func = instance
        .get_typed_func::<(String,), (String,)>(&mut store, "run")
        .map_err(runtime)?;
    let encoded = serde_json::to_string(&input).map_err(runtime)?;
    // Epoch interruption provides a hard deadline without blocking a timer thread.
    let deadline_engine = engine.clone();
    let deadline = Duration::from_millis(limits.wall_clock_ms);
    std::thread::scope(|scope| {
        let (cancel_timer, timer_cancelled) = std::sync::mpsc::channel();
        let deadline_thread = scope.spawn(move || {
            if timer_cancelled.recv_timeout(deadline).is_err() {
                deadline_engine.increment_epoch();
            }
        });
        let result = func
            .call(&mut store, (encoded,))
            .map_err(classify)
            .and_then(|result| {
                func.post_return(&mut store).map_err(classify)?;
                serde_json::from_str::<serde_json::Value>(&result.0).map_err(|e| {
                    Failure::InvalidInput {
                        message: format!("component returned invalid JSON: {e}"),
                    }
                })?;
                Ok(result.0)
            });
        let _ = cancel_timer.send(());
        let _ = deadline_thread.join();
        result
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
}
