# perf-sample-fold

Offline aggregation for bounded weighted stack samples. Each UTF-8 input row is `pid tid event weight frame;frame;...`: PID and TID are unsigned 32-bit integers, weight is an unsigned 64-bit integer, and event is one whitespace-free token. Frame names may contain spaces and are separated by semicolons. Frames are ordered root-to-leaf. Blank lines and lines beginning with `#` are ignored. Malformed rows produce line-numbered diagnostics on stderr and are skipped.

Default limits are 64 KiB per row, 512 frames per sample, and 4096 UTF-8 bytes per frame. Aggregation saturates at `u64::MAX`; weights are additive sample counts/costs, not inferred time units. Dimension filters are available through the library API for PID, TID, and event. Collapsed output emits self cost per complete stack. JSON output maps complete stack strings to inclusive and self costs; it is a flat representation of the prefix tree. The command-line tool currently applies no dimension filters.

Run `cargo run --offline --manifest-path Cargo.toml -- collapsed < samples.txt` or replace `collapsed` with `json`. Generate deterministic synthetic workload with `cargo run --offline --manifest-path Cargo.toml -- generate 100000`.
