# ETag Range Cache

An asynchronous Rust library and local workload driver for caching large HTTP objects by byte range. Each read is pinned to the strong ETag observed by its metadata request. Range requests carry `If-Match`, and the cache accepts a response only when its status, ETag, `Content-Range`, length, and identity encoding agree with the requested object version.

The cache stores fixed-size blocks under the URL and ETag, evicts least-recently-used blocks to stay within a byte budget, and shares in-flight block fetches among readers. A short coalescing window groups adjacent pending blocks into bounded origin range requests. Shared fetch tasks are owned by the cache, so dropping a caller does not cancel work needed by other readers.

## Run

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- selfcheck --seed 731 --readers 32 --requests 1000
```

The selfcheck starts a scripted HTTP origin on a loopback port. It verifies returned bytes against the source selected by each returned ETag, replaces the object between workload halves, and checks overlap coalescing, waiter cancellation, truncated bodies, and ignored ranges.

## Library use

```rust,no_run
use etag_range_cache::{CacheConfig, RangeCache};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let cache = RangeCache::new(CacheConfig::default())?;
let result = cache.get("https://example.invalid/large-object", 0..4096).await?;
println!("{} bytes from {}", result.bytes.len(), result.etag);
# Ok(())
# }
```

Ranges use a half-open interval. `CacheConfig` controls block size, total cached bytes, maximum caller range size, maximum concurrent origin requests, and the coalescing delay. Malformed responses and version changes return errors without assembling bytes from different ETags.
