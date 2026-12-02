# OCI rootfs resolver

A bounded, in-memory resolver for ordered OCI layer TAR archives. It validates and normalizes archive paths, applies file additions/replacements and OCI whiteouts, and emits a deterministic manifest with the layer that supplied each surviving path. Archive payloads are never extracted to the host filesystem.

## Fixtures

`fixtures/layer-00-base.tar` supplies initial files. `fixtures/layer-01-changes.tar` replaces `app/config.txt`, removes `var/log/old.log` and `var/cache/deep/item` through standard `.wh.<name>` whiteouts, and marks `opaque/` opaque before adding `opaque/new.txt`. The opaque marker removes all lower-layer descendants of that directory, including nested descendants. `fixtures/layer-unsafe-traversal.tar` contains `../escape.txt` and must be rejected.

Resolve the first two archives in that order to inspect the merged manifest and change report. Repeating resolution with the same layers should produce byte-for-byte identical output. The unsafe archive should fail without changing any filesystem state.
