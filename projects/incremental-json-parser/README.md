# Incremental JSON parser

A bounded, event-driven JSON parser that retains token and grammar state between arbitrary byte chunks. Run `cargo run --manifest-path Cargo.toml -- [FILE] --events --chunk-size 1024`; stdin is used when FILE is omitted. Events are printed as Rust debug values. The library API is `Parser::feed` and `Parser::finish`.
