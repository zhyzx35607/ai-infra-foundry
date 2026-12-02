//! Bounded, deterministic execution for JSON-in/JSON-out WASM components.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use wasmtime::{
    component::{Component, Linker},
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub input_bytes: usize,
    pub deadline_ms: u64,
    pub max_host_calls: usize,
    pub max_metadata_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 1_000_000,
            memory_bytes: 64 * 1024 * 1024,
            input_bytes: 1024 * 1024,
            deadline_ms: 5_000,
            max_host_calls: 128,
            max_metadata_bytes: 4096,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConfigFile {
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Success,
    GuestTrap,
    FuelExhausted,
    MemoryLimit,
    Timeout,
    MalformedComponent,
    CapabilityRejected,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostCallRecord {
    pub sequence: usize,
    pub capability: String,
    pub metadata: serde_json::Value,
    pub allowed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub outcome: OutcomeKind,
    pub output: Option<serde_json::Value>,
    pub error: Option<String>,
    pub fuel_limit: u64,
    pub memory_limit_bytes: usize,
    pub input_bytes: usize,
    pub elapsed_ms: u128,
    pub host_calls: Vec<HostCallRecord>,
}

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("invalid configuration: {0}")]
    Configuration(String),
    #[error("input exceeds configured maximum of {maximum} bytes")]
    InputTooLarge { maximum: usize },
    #[error("invalid JSON input: {0}")]
    InvalidInput(String),
    #[error("cannot read component: {0}")]
    Io(#[from] std::io::Error),
}

struct State {
    limits: StoreLimits,
    calls: Vec<HostCallRecord>,
    allowed: BTreeSet<String>,
    max_calls: usize,
    max_metadata: usize,
    rejected: bool,
}

pub fn execute(path: &Path, input: &str, config: &ConfigFile) -> Result<Outcome, HarnessError> {
    validate_config(config)?;
    if input.len() > config.limits.input_bytes {
        return Err(HarnessError::InputTooLarge {
            maximum: config.limits.input_bytes,
        });
    }
    let value: serde_json::Value = serde_json::from_str(input)
        .map_err(|error| HarnessError::InvalidInput(error.to_string()))?;
    let encoded = serde_json::to_string(&value)
        .map_err(|error| HarnessError::InvalidInput(error.to_string()))?;
    let started = std::time::Instant::now();
    let mut engine_config = Config::new();
    engine_config
        .wasm_component_model(true)
        .consume_fuel(true)
        .epoch_interruption(true);
    let engine = Engine::new(&engine_config)
        .map_err(|error| HarnessError::Configuration(error.to_string()))?;
    let component = match Component::from_file(&engine, path) {
        Ok(component) => component,
        Err(error) => {
            return Ok(outcome(
                OutcomeKind::MalformedComponent,
                None,
                Some(format!("{error:#}")),
                config,
                input.len(),
                started.elapsed(),
                Vec::new(),
            ))
        }
    };
    let state = State {
        limits: StoreLimitsBuilder::new()
            .memory_size(config.limits.memory_bytes)
            .build(),
        calls: Vec::new(),
        allowed: config.capabilities.clone(),
        max_calls: config.limits.max_host_calls,
        max_metadata: config.limits.max_metadata_bytes,
        rejected: false,
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|state| &mut state.limits);
    store
        .set_fuel(config.limits.fuel)
        .map_err(|error| HarnessError::Configuration(error.to_string()))?;
    store.set_epoch_deadline(1);
    let mut linker: Linker<State> = Linker::new(&engine);
    linker
        .root()
        .instance("host")
        .and_then(|mut host| {
            host.func_wrap(
                "call",
                |mut store, (capability, metadata): (String, String)| {
                    let metadata_value: serde_json::Value = serde_json::from_str(&metadata)
                        .unwrap_or(serde_json::Value::String(metadata.clone()));
                    let state = store.data_mut();
                    let allowed = capability.len() <= state.max_metadata
                        && metadata.len() <= state.max_metadata
                        && state.calls.len() < state.max_calls
                        && state.allowed.contains(&capability);
                    let sequence = state.calls.len();
                    state.calls.push(HostCallRecord {
                        sequence,
                        capability: capability.clone(),
                        metadata: truncate_metadata(metadata_value, state.max_metadata),
                        allowed,
                    });
                    if !allowed {
                        state.rejected = true;
                        return Err(anyhow::anyhow!("capability rejected: {capability}"));
                    }
                    Ok((String::from("{}"),))
                },
            )
        })
        .map_err(|error| HarnessError::Configuration(error.to_string()))?;
    let deadline_engine = engine.clone();
    let timed_out = Arc::new(AtomicBool::new(false));
    let timer_flag = Arc::clone(&timed_out);
    let deadline = Duration::from_millis(config.limits.deadline_ms);
    let (cancel, cancelled) = std::sync::mpsc::channel();
    let timer = std::thread::spawn(move || {
        if cancelled.recv_timeout(deadline).is_err() {
            timer_flag.store(true, Ordering::SeqCst);
            deadline_engine.increment_epoch();
        }
    });
    let result = (|| {
        let instance = linker
            .instantiate(&mut store, &component)
            .map_err(|error| format!("{error:#}"))?;
        let function = instance
            .get_typed_func::<(String,), (String,)>(&mut store, "run")
            .map_err(|error| error.to_string())?;
        let result = function
            .call(&mut store, (encoded,))
            .map_err(|error| format!("{error:#}"))?;
        function
            .post_return(&mut store)
            .map_err(|error| format!("{error:#}"))?;
        serde_json::from_str::<serde_json::Value>(&result.0)
            .map_err(|error| format!("guest returned invalid JSON: {error}"))
    })();
    let _ = cancel.send(());
    let _ = timer.join();
    let calls = store.data().calls.clone();
    if timed_out.load(Ordering::SeqCst) {
        return Ok(outcome(
            OutcomeKind::Timeout,
            None,
            Some("execution deadline exceeded".into()),
            config,
            input.len(),
            started.elapsed(),
            calls,
        ));
    }
    match result {
        Ok(output) => Ok(outcome(
            OutcomeKind::Success,
            Some(output),
            None,
            config,
            input.len(),
            started.elapsed(),
            calls,
        )),
        Err(error) => {
            let lower = error.to_lowercase();
            let kind = if store.data().rejected {
                OutcomeKind::CapabilityRejected
            } else if lower.contains("fuel") {
                OutcomeKind::FuelExhausted
            } else if lower.contains("memory") || lower.contains("resource limit") {
                OutcomeKind::MemoryLimit
            } else if lower.contains("epoch") || lower.contains("interrupt") {
                OutcomeKind::Timeout
            } else {
                OutcomeKind::GuestTrap
            };
            Ok(outcome(
                kind,
                None,
                Some(bound_error(error, config.limits.max_metadata_bytes)),
                config,
                input.len(),
                started.elapsed(),
                calls,
            ))
        }
    }
}

fn validate_config(config: &ConfigFile) -> Result<(), HarnessError> {
    let limits = &config.limits;
    if limits.fuel == 0
        || limits.memory_bytes == 0
        || limits.input_bytes == 0
        || limits.deadline_ms == 0
        || limits.max_host_calls == 0
        || limits.max_metadata_bytes == 0
    {
        return Err(HarnessError::Configuration(
            "all resource limits must be greater than zero".into(),
        ));
    }
    if config
        .capabilities
        .iter()
        .any(|capability| capability.is_empty() || capability.len() > limits.max_metadata_bytes)
    {
        return Err(HarnessError::Configuration(
            "capability names must be non-empty and fit the metadata bound".into(),
        ));
    }
    Ok(())
}

fn truncate_metadata(value: serde_json::Value, maximum: usize) -> serde_json::Value {
    let text = value.to_string();
    if text.len() <= maximum {
        value
    } else {
        serde_json::json!({"truncated": true, "bytes": text.len(), "preview": text.chars().take(maximum / 4).collect::<String>()})
    }
}

fn bound_error(error: String, maximum: usize) -> String {
    if error.len() <= maximum {
        error
    } else {
        let suffix = if maximum >= '…'.len_utf8() {
            "…"
        } else {
            ""
        };
        let mut end = maximum.saturating_sub(suffix.len()).min(error.len());
        while !error.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}{}", &error[..end], suffix)
    }
}

fn outcome(
    kind: OutcomeKind,
    output: Option<serde_json::Value>,
    error: Option<String>,
    config: &ConfigFile,
    input_bytes: usize,
    elapsed: Duration,
    host_calls: Vec<HostCallRecord>,
) -> Outcome {
    Outcome {
        outcome: kind,
        output,
        error,
        fuel_limit: config.limits.fuel,
        memory_limit_bytes: config.limits.memory_bytes,
        input_bytes,
        elapsed_ms: elapsed.as_millis(),
        host_calls,
    }
}
