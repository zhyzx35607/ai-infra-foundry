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
            &grant.host_path,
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
    let input =
        serde_json::from_str::<serde_json::Value>(input).map_err(|e| Failure::InvalidInput {
            message: e.to_string(),
        })?;
    let encoded = serde_json::to_string(&input).map_err(runtime)?;
    // Epoch interruption provides a hard deadline without blocking a timer thread.
    let deadline_engine = engine.clone();
    let deadline = Duration::from_millis(limits.wall_clock_ms);
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        deadline_engine.increment_epoch();
    });
    func.call(&mut store, (encoded,))
        .map_err(classify)
        .and_then(|result| {
            func.post_return(&mut store).map_err(classify)?;
            serde_json::from_str::<serde_json::Value>(&result.0).map_err(|e| {
                Failure::InvalidInput {
                    message: format!("component returned invalid JSON: {e}"),
                }
            })?;
            Ok(result.0)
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
    if lower.contains("fuel") {
        Failure::FuelExhausted
    } else if lower.contains("memory") || lower.contains("resource limit") {
        Failure::MemoryLimit
    } else if lower.contains("epoch") || lower.contains("interrupt") {
        Failure::Timeout
    } else {
        Failure::Trap { message }
    }
}
