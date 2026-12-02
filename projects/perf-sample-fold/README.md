# perf-sample-fold

Offline aggregation for bounded weighted stack samples. Input lines use `pid tid event weight frame;frame;...`. Blank lines and `#` comments are ignored. Frames are ordered root-to-leaf. Limits default to 64 KiB per line, 512 frames, and 4096 bytes per frame. Malformed rows produce line-numbered diagnostics on stderr.

Run `cargo run --offline --manifest-path Cargo.toml -- collapsed < samples.txt` or replace `collapsed` with `json`. Generate workload with `cargo run --offline --manifest-path Cargo.toml -- generate 100000`.
