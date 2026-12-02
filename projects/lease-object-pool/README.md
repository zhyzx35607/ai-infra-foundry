# Lease-Based Bounded Object Pool

A synchronous generic object pool with bounded creation, exclusive RAII leases, idle reuse, timed acquisition, observable metrics, and deterministic shutdown. Dropping a lease returns its object; after shutdown, returned objects are discarded. Shutdown drops idle objects immediately and wakes blocked acquisitions, which fail with `AcquireError::Closed`. An acquisition timeout reports `AcquireError::Timeout`.

`ObjectPool::new(capacity, factory)` requires positive capacity. `acquire()` waits without a deadline and `acquire_timeout(Duration)` waits up to a fixed deadline. The factory is invoked only after atomically reserving a slot; as usual for pool APIs, a factory panic propagates to the calling thread.

Run `cargo test --manifest-path projects/lease-object-pool/Cargo.toml` and `cargo clippy --manifest-path projects/lease-object-pool/Cargo.toml --all-targets -- -D warnings`. Run the deterministic contention workload with `cargo bench --manifest-path projects/lease-object-pool/Cargo.toml --bench contention`.
