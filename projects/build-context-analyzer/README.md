# Build Context Analyzer

Analyze filesystem reachability in a local container build context without building an image or contacting a registry.

```sh
cargo run --release -- ./context --stage compile --format json --max-bytes 10485760
```

The analyzer reads `.dockerignore`, walks paths in stable lexical order, and reports each path's last matching rule line. Patterns support `*`, `?`, `**`, slash-delimited paths, ordered `!` negation, and comments. Character classes and parent traversal are rejected. Directories are traversed to expose path-level decisions even when a parent is excluded. Secret markers are configurable through the library API. CLI markers default to `.env`, `id_rsa`, `secret`, `credential`, and `token`.
