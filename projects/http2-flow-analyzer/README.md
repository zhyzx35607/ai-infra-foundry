# HTTP/2 Flow Analyzer

Offline, bounded HTTP/2 frame capture analyzer. It accepts the binary frame sequence after any connection preface and emits deterministic JSON Lines: frame records followed by diagnostic records.

```sh
cargo run --manifest-path projects/http2-flow-analyzer/Cargo.toml -- capture.bin
```

Limits are configurable with `--max-frame-size`, `--max-header-block-size`, and `--max-capture-size`. A partial final frame produces an `incomplete_capture` finding. The analyzer tracks stream DATA receive windows, peer send windows, SETTINGS_INITIAL_WINDOW_SIZE, WINDOW_UPDATE, and stream lifecycle.
