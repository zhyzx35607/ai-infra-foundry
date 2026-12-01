use std::{path::Path, sync::mpsc, time::Duration};

use serde::Serialize;
use wasmtime::{Caller, Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

#[derive(Clone, Debug)]
pub struct Limits {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub wall_clock: Duration,
    pub input_bytes: usize,
    pub output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 1_000_000,
            memory_bytes: 64 * 1024 * 1024,
            wall_clock: Duration::from_secs(5),
            input_bytes: 1024 * 1024,
            output_bytes: 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    Completed,
    FuelExhausted,
    MemoryLimit,
    Timeout,
    Trap,
    HostCallRejected,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecutionRecord {
    pub termination: Termination,
    pub consumed_fuel: Option<u64>,
    pub memory_bytes: usize,
    pub output: Vec<u8>,
    pub error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum MeterError {
    #[error("input exceeds configured maximum of {maximum} bytes")]
    InputTooLarge { maximum: usize },
    #[error("cannot configure WebAssembly engine: {0}")]
    Engine(String),
    #[error("cannot load WebAssembly module: {0}")]
    Module(String),
    #[error("cannot link permitted host interface: {0}")]
    Link(String),
    #[error("export `{0}` must have signature () -> () or () -> i32")]
    Export(String),
}

struct HostState {
    limits: StoreLimits,
    input: Vec<u8>,
    output: Vec<u8>,
    output_limit: usize,
    rejected: Option<String>,
}

/// Execute a no-argument function returning nothing or an `i32` with the three imports in module `meter`.
/// `input_len() -> i32`, `read_input(i32, i32) -> i32`, and
/// `write_output(i32, i32) -> i32` form the complete host allowlist. Host-buffer
/// imports require the module to export its linear memory as `memory`.
pub fn execute(
    module_path: &Path,
    export_name: &str,
    input: &[u8],
    limits: &Limits,
) -> Result<ExecutionRecord, MeterError> {
    let input_limit = limits.input_bytes.min(i32::MAX as usize);
    if input.len() > input_limit {
        return Err(MeterError::InputTooLarge {
            maximum: input_limit,
        });
    }

    let mut config = Config::new();
    config.consume_fuel(true).epoch_interruption(true);
    let engine = Engine::new(&config).map_err(|error| MeterError::Engine(error.to_string()))?;
    let module = Module::from_file(&engine, module_path)
        .map_err(|error| MeterError::Module(error.to_string()))?;
    for import in module.imports() {
        let permitted = import.module() == "meter"
            && matches!(import.name(), "input_len" | "read_input" | "write_output");
        if !permitted {
            return Ok(ExecutionRecord {
                termination: Termination::HostCallRejected,
                consumed_fuel: None,
                memory_bytes: 0,
                output: Vec::new(),
                error: Some(format!(
                    "import `{}::{}` is not allowlisted",
                    import.module(),
                    import.name()
                )),
            });
        }
    }
    let mut linker = Linker::new(&engine);
    linker
        .func_wrap(
            "meter",
            "input_len",
            |caller: Caller<'_, HostState>| -> i32 { caller.data().input.len() as i32 },
        )
        .map_err(|error| MeterError::Link(error.to_string()))?;
    linker
        .func_wrap(
            "meter",
            "read_input",
            |mut caller: Caller<'_, HostState>, pointer: i32, capacity: i32| -> i32 {
                let (Some(pointer), Some(capacity)) = (
                    usize::try_from(pointer).ok(),
                    usize::try_from(capacity).ok(),
                ) else {
                    caller.data_mut().rejected = Some("negative input buffer range".into());
                    return -1;
                };
                let bytes = caller.data().input.clone();
                let memory = match caller
                    .get_export("memory")
                    .and_then(|export| export.into_memory())
                {
                    Some(memory) => memory,
                    None => {
                        caller.data_mut().rejected = Some("module does not export memory".into());
                        return -1;
                    }
                };
                if bytes.len() > capacity {
                    caller.data_mut().rejected = Some("input buffer is too small".into());
                    return -1;
                }
                if memory.write(&mut caller, pointer, &bytes).is_err() {
                    caller.data_mut().rejected =
                        Some("input buffer range is outside memory".into());
                    return -1;
                }
                bytes.len() as i32
            },
        )
        .map_err(|error| MeterError::Link(error.to_string()))?;
    linker
        .func_wrap(
            "meter",
            "write_output",
            |mut caller: Caller<'_, HostState>, pointer: i32, length: i32| -> i32 {
                let (Some(pointer), Some(length)) =
                    (usize::try_from(pointer).ok(), usize::try_from(length).ok())
                else {
                    caller.data_mut().rejected = Some("negative output buffer range".into());
                    return -1;
                };
                if length
                    > caller
                        .data()
                        .output_limit
                        .saturating_sub(caller.data().output.len())
                {
                    caller.data_mut().rejected = Some("output buffer limit exceeded".into());
                    return -1;
                }
                let memory = match caller
                    .get_export("memory")
                    .and_then(|export| export.into_memory())
                {
                    Some(memory) => memory,
                    None => {
                        caller.data_mut().rejected = Some("module does not export memory".into());
                        return -1;
                    }
                };
                if pointer
                    .checked_add(length)
                    .is_none_or(|end| end > memory.data_size(&caller))
                {
                    caller.data_mut().rejected =
                        Some("output buffer range is outside memory".into());
                    return -1;
                }
                let mut bytes = vec![0; length];
                if memory.read(&caller, pointer, &mut bytes).is_err() {
                    caller.data_mut().rejected =
                        Some("output buffer range is outside memory".into());
                    return -1;
                }
                caller.data_mut().output.extend_from_slice(&bytes);
                length as i32
            },
        )
        .map_err(|error| MeterError::Link(error.to_string()))?;

    let state = HostState {
        limits: StoreLimitsBuilder::new()
            .memory_size(limits.memory_bytes)
            .trap_on_grow_failure(true)
            .build(),
        input: input.to_vec(),
        output: Vec::new(),
        output_limit: limits.output_bytes,
        rejected: None,
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|state| &mut state.limits);
    store.set_fuel(limits.fuel).expect("fuel metering enabled");
    store.set_epoch_deadline(1);
    let instance = match linker.instantiate(&mut store, &module) {
        Ok(instance) => instance,
        Err(error) => {
            let consumed_fuel = store.get_fuel().ok().map(|remaining| limits.fuel - remaining);
            let rejected = store.data().rejected.clone();
            if let Some(detail) = rejected {
                return Ok(ExecutionRecord {
                    termination: Termination::HostCallRejected,
                    consumed_fuel,
                    memory_bytes: 0,
                    output: Vec::new(),
                    error: Some(detail),
                });
            }
            let trap = error.downcast_ref::<Trap>().copied();
            return Ok(record_error(error.to_string(), consumed_fuel, 0, Vec::new(), None, trap));
        }
    };
    let function_void = instance
        .get_typed_func::<(), ()>(&mut store, export_name)
        .ok();
    let function_i32 = instance
        .get_typed_func::<(), i32>(&mut store, export_name)
        .ok();
    if function_void.is_none() && function_i32.is_none() {
        return Err(MeterError::Export(export_name.to_owned()));
    }

    let timer_engine = engine.clone();
    let deadline = limits.wall_clock;
    let (cancel, cancelled) = mpsc::channel();
    let timer = std::thread::spawn(move || {
        if cancelled.recv_timeout(deadline).is_err() {
            timer_engine.increment_epoch();
        }
    });
    let result = if let Some(function) = function_void {
        function
            .call(&mut store, ())
            .map_err(|error| (error.to_string(), error.downcast_ref::<Trap>().copied()))
    } else if let Some(function) = function_i32 {
        function
            .call(&mut store, ())
            .map(|_| ())
            .map_err(|error| (error.to_string(), error.downcast_ref::<Trap>().copied()))
    } else {
        unreachable!("an accepted export signature was checked above")
    };
    let _ = cancel.send(());
    let _ = timer.join();

    let consumed_fuel = store.get_fuel().ok().map(|remaining| limits.fuel - remaining);
    let memory_bytes = instance
        .get_export(&mut store, "memory")
        .and_then(|export| export.into_memory())
        .map_or(0, |memory| memory.data_size(&store));
    let host_rejection = store.data().rejected.clone();
    let output = store.data().output.clone();
    match result {
        Ok(()) => Ok(ExecutionRecord {
            termination: if host_rejection.is_some() {
                Termination::HostCallRejected
            } else {
                Termination::Completed
            },
            consumed_fuel,
            memory_bytes,
            output,
            error: host_rejection,
        }),
        Err((message, trap)) => {
            let rejected = store.data().rejected.clone();
            Ok(record_error(
                message,
                consumed_fuel,
                memory_bytes,
                output,
                rejected,
                trap,
            ))
        }
    }
}

fn record_error(
    message: String,
    consumed_fuel: Option<u64>,
    memory_bytes: usize,
    output: Vec<u8>,
    rejected: Option<String>,
    trap: Option<Trap>,
) -> ExecutionRecord {
    let lower = message.to_lowercase();
    let (termination, detail) = if let Some(rejected) = rejected {
        (Termination::HostCallRejected, rejected)
    } else if trap == Some(Trap::OutOfFuel) {
        (Termination::FuelExhausted, message)
    } else if trap == Some(Trap::Interrupt) {
        (Termination::Timeout, message)
    } else if trap == Some(Trap::MemoryOutOfBounds)
        || lower.contains("forcing trap when growing memory")
        || lower.contains("forcing trap when allocating memory")
        || lower.contains("growth operation limited")
        || lower.contains("failed to grow memory")
        || lower.contains("memory minimum size")
    {
        (Termination::MemoryLimit, message)
    } else if lower.contains("epoch") || lower.contains("interrupt") {
        (Termination::Timeout, message)
    } else {
        (Termination::Trap, message)
    };
    ExecutionRecord {
        termination,
        consumed_fuel,
        memory_bytes,
        output,
        error: Some(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name)
    }

    #[test]
    fn fixture_outcomes_cover_completion_fuel_memory_and_import_rejection() {
        let completed = execute(&fixture("normal.wasm"), "run", b"", &Limits::default()).unwrap();
        assert_eq!(completed.termination, Termination::Completed);
        assert!(completed.consumed_fuel.is_some());

        let looping = execute(
            &fixture("loop.wasm"),
            "run",
            b"",
            &Limits {
                fuel: 10_000,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(looping.termination, Termination::FuelExhausted);
        let repeated_loop = execute(
            &fixture("loop.wasm"),
            "run",
            b"",
            &Limits {
                fuel: 10_000,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(looping.consumed_fuel, repeated_loop.consumed_fuel);

        let memory = execute(
            &fixture("memory_growth.wasm"),
            "run",
            b"",
            &Limits {
                memory_bytes: 65_536,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(memory.termination, Termination::MemoryLimit);

        let forbidden = execute(
            &fixture("forbidden_import.wasm"),
            "run",
            b"",
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(forbidden.termination, Termination::HostCallRejected);
    }
}
