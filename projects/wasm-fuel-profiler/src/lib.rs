use serde::Serialize;
use std::{collections::BTreeMap, path::Path};
use wasmtime::{Config, Engine, Linker, Module, Store, Trap};

#[derive(Clone, Debug)]
pub struct Limits {
    pub input_bytes: usize,
    pub fuel: u64,
    pub host_calls: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 16 * 1024 * 1024,
            fuel: 1_000_000,
            host_calls: 10_000,
        }
    }
}
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("module exceeds input limit ({maximum} bytes)")]
    InputLimit { maximum: usize },
    #[error("cannot read module: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid module: {0}")]
    Invalid(String),
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    FuelExhausted,
    HostCallBudgetExhausted,
    Trap,
}
#[derive(Debug, Clone, Serialize)]
pub struct FunctionCost {
    pub index: usize,
    pub name: Option<String>,
    pub fuel: Option<u64>,
    pub attribution: &'static str,
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub status: Status,
    pub fuel_budget: u64,
    pub fuel_consumed: Option<u64>,
    pub host_call_budget: u64,
    pub host_calls: u64,
    pub host_calls_by_category: BTreeMap<String, u64>,
    pub budget_exhaustion: Option<String>,
    pub functions: Vec<FunctionCost>,
    pub error: Option<String>,
}

pub fn profile(path: &Path, export: &str, limits: &Limits) -> Result<Report, ProfileError> {
    let bytes = std::fs::read(path)?;
    profile_bytes(&bytes, export, limits)
}
pub fn profile_bytes(bytes: &[u8], export: &str, limits: &Limits) -> Result<Report, ProfileError> {
    if bytes.len() > limits.input_bytes {
        return Err(ProfileError::InputLimit {
            maximum: limits.input_bytes,
        });
    }
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config).map_err(|e| ProfileError::Invalid(e.to_string()))?;
    let module = Module::new(&engine, bytes).map_err(|e| ProfileError::Invalid(e.to_string()))?;
    let functions = module
        .functions()
        .enumerate()
        .map(|(index, _)| FunctionCost {
            index,
            name: None,
            fuel: None,
            attribution: "unavailable: Wasmtime exposes aggregate fuel, not per-function fuel",
        })
        .collect();
    let mut report = Report {
        schema_version: 1,
        status: Status::Completed,
        fuel_budget: limits.fuel,
        fuel_consumed: Some(0),
        host_call_budget: limits.host_calls,
        host_calls: 0,
        host_calls_by_category: BTreeMap::new(),
        budget_exhaustion: None,
        functions,
        error: None,
    };
    // Deliberately allow only a deterministic, metered host-call probe interface.
    let mut linker = Linker::<HostState>::new(&engine);
    for import in module.imports() {
        if import.module() != "profiler" || import.name() != "host_call" {
            report.status = Status::Trap;
            report.error = Some(format!(
                "disallowed import `{}::{}`",
                import.module(),
                import.name()
            ));
            return Ok(report);
        }
    }
    linker
        .func_wrap(
            "profiler",
            "host_call",
            |mut caller: wasmtime::Caller<'_, HostState>, category: i32| {
                let state = caller.data_mut();
                if state.count >= state.limit {
                    state.exhausted = true;
                    return Err(Trap::Unreachable);
                }
                state.count += 1;
                *state.categories.entry(category.to_string()).or_insert(0) += 1;
                Ok::<(), Trap>(())
            },
        )
        .map_err(|e| ProfileError::Invalid(e.to_string()))?;
    let mut store = Store::new(
        &engine,
        HostState {
            count: 0,
            limit: limits.host_calls,
            categories: BTreeMap::new(),
            exhausted: false,
        },
    );
    store
        .set_fuel(limits.fuel)
        .map_err(|e| ProfileError::Invalid(e.to_string()))?;
    let instance = match linker.instantiate(&mut store, &module) {
        Ok(i) => i,
        Err(e) => {
            report.status = Status::Trap;
            report.error = Some(e.to_string());
            return Ok(report);
        }
    };
    let result = instance
        .get_typed_func::<(), ()>(&mut store, export)
        .and_then(|f| f.call(&mut store, ()));
    report.host_calls = store.data().count;
    report.host_calls_by_category = store.data().categories.clone();
    report.fuel_consumed = store.get_fuel().ok().map(|left| limits.fuel - left);
    match result {
        Ok(()) => {}
        Err(e) => {
            let t = e.downcast_ref::<Trap>().copied();
            if t == Some(Trap::OutOfFuel) {
                report.status = Status::FuelExhausted;
                report.budget_exhaustion = Some("instruction_fuel".into())
            } else if store.data().exhausted {
                report.status = Status::HostCallBudgetExhausted;
                report.budget_exhaustion = Some("host_calls".into())
            } else {
                report.status = Status::Trap;
                report.error = Some(e.to_string())
            }
        }
    }
    Ok(report)
}
struct HostState {
    count: u64,
    limit: u64,
    categories: BTreeMap<String, u64>,
    exhausted: bool,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_and_bounded() {
        let wasm = wat::parse_str("(module (func (export \"run\") (loop br 0)))").unwrap();
        let l = Limits {
            fuel: 100,
            host_calls: 2,
            input_bytes: 10000,
        };
        let a = profile_bytes(&wasm, "run", &l).unwrap();
        let b = profile_bytes(&wasm, "run", &l).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(a.status, Status::FuelExhausted);
        assert!(matches!(
            profile_bytes(
                &wasm,
                "run",
                &Limits {
                    input_bytes: 1,
                    ..l
                }
            ),
            Err(ProfileError::InputLimit { .. })
        ));
    }
}
