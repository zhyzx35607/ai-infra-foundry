# WebAssembly Component Fuel Attributor

This tool produces configurable static fuel estimates for exported functions in a WebAssembly
core module or component. It follows direct function calls, traces component function exports
through core instances and aliases, charges host imports using exact configured names, and
reports per-export reachability and a highest-cost known call chain.

For components, the analyzer follows embedded core modules, core-instance imports and exports,
component-instance function aliases, canonical lifts and lowers, and component function exports.
Each modeled lift or lower adds the configurable `canonical_abi` charge. Component imports of
functions use their full import name as the host-cost key. Canonical options and component
features outside this subset produce an explicit diagnostic; a reachable adapter with unsupported
options has an unknown export estimate. Instantiation of an imported core module is unsupported
and returns an explicit analysis error. The reader supports core module version 1 and reports
unsupported operators and proposals with the affected function index.

## Run

~~~text
cargo run --manifest-path projects/wasm-component-fuel-attributor/Cargo.toml -- module.wasm --pretty
~~~

Pass a JSON cost model with --costs. Omitted fields use defaults.

~~~json
{
  "control": 1,
  "call": 3,
  "local_global": 1,
  "load_store": 2,
  "constant": 1,
  "numeric": 1,
  "conversion": 1,
  "canonical_abi": 8,
  "default_host_call": 100,
  "host_calls": {
    "wasi_snapshot_preview1.fd_write": 250
  }
}
~~~

Host costs use exact module.field import names. The report is JSON with function-local costs,
per-export total estimates, dominant paths, reachable export names, and diagnostics. A null
export estimate indicates recursion, an indirect call with unknown targets, or arithmetic
overflow.

Each decoded operator is charged once. The analyzer does not multiply costs for loop iterations,
branch frequencies, input-dependent repetition, or execution of a module start function. It
reports when a start function is excluded.

Input and analysis limits are configurable through the library Limits type. Defaults cap inputs
and sections at 16 MiB, functions at 100,000, component items at 100,000, exports at 10,000,
decoded instructions at 1,000,000, and graph work at 2,000,000 steps.

## Verify

~~~text
cargo test --manifest-path projects/wasm-component-fuel-attributor/Cargo.toml --offline
cargo clippy --manifest-path projects/wasm-component-fuel-attributor/Cargo.toml --offline --all-targets -- -D warnings
~~~
