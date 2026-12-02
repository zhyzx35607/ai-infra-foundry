# Multipart Upload Planner

Deterministic bounded planner for multipart uploads. It accepts byte sizes, service part bounds, maximum part count and concurrency, a buffered-memory budget, and a retry probability with retry limit. The output reports selected part size and concurrency, part and request counts, expected transfer volume, retry waste, buffered memory, and progress retained after a failed part.

Run tests and lint with `cargo test --manifest-path projects/multipart-upload-planner/Cargo.toml` and `cargo clippy --manifest-path projects/multipart-upload-planner/Cargo.toml --all-targets -- -D warnings`.

Plan JSON input with `cargo run --quiet --manifest-path projects/multipart-upload-planner/Cargo.toml -- projects/multipart-upload-planner/fixtures/small.json`. The command emits deterministic JSON. `search_candidates` bounds a uniform search of legal part sizes, with endpoints and the memory boundary added to the candidate set. The objective minimizes expected transferred bytes plus a fixed 64 KiB-equivalent request cost per expected request. Retry waste assumes each non-final part independently incurs up to `max_retries` attempts with the supplied per-attempt retry probability. Progress retained is total object bytes minus the failed part's bytes, modeling independent part completion and resumability.

Fixtures cover a small upload, the maximum part count, constrained buffering, and an infeasible 1 TiB upload under the 10,000-part service limit.
