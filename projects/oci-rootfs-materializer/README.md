# OCI rootfs materializer

This project reads a local OCI image layout and publishes its merged root filesystem without a container daemon, image execution, or network access. It supports one OCI image manifest, an OCI image configuration, and SHA-256-addressed uncompressed tar or gzip-compressed tar layers.

From this directory, use the following command to validate and materialize an image layout.

```sh
python3 -m oci_rootfs materialize ./layout ./rootfs
```

The destination must not already exist. Materialization takes place in a private sibling staging directory and the completed tree is renamed into place only after all descriptors, blob digests, configuration diff IDs, and layer archives validate.

Run the synthetic integration verifier with this command.

```sh
python3 -m oci_rootfs verify --seed 47
```

The verifier covers file replacement, deletion and opaque whiteouts, SHA-256 corruption, and traversal rejection. Run `python3 -m oci_rootfs generate ./layout --seed 47` to write the valid synthetic layout.

The layer reader applies whiteouts before entries from the same layer. Archive paths are limited to 128 components and resolved relative to an open root directory. The reader rejects symlink traversal, escaping hard links, device nodes, sparse entries, unsupported extended attributes, and oversized members. Output metadata is returned in layer and path order for reproducible reporting.
