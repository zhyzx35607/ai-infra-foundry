# python-sdist-auditor

An offline Rust auditor for Python source distributions. It reads a JSON manifest and a `.tar` or `.tar.gz` archive without extracting files, bounds compressed and expanded sizes, rejects unsafe paths and non-regular entries, detects duplicate paths, hashes regular files, and reports expected/missing/unexpected paths and metadata mismatches in stable JSON.

Manifest paths are archive-relative paths, including the source distribution's top-level directory. `expected` lists checked-in source/build inputs and `generated` lists generated inputs that must be present. Both sets participate in the same completeness check. `build_system`, when supplied, declares the expected PEP 517 backend, build requirements, and backend path.

```json
{
  "name": "sample",
  "version": "1.0",
  "expected": ["sample-1.0/module.py", "sample-1.0/PKG-INFO", "sample-1.0/pyproject.toml"],
  "generated": [],
  "build_system": {
    "requires": ["setuptools>=68"],
    "backend": "setuptools.build_meta",
    "backend_path": []
  }
}
```

Run with:

```sh
cargo run --manifest-path projects/python-sdist-auditor/Cargo.toml -- \
  --archive sample-1.0.tar.gz --manifest manifest.json --fail-on-drift
```

The command always emits a deterministic JSON report for a valid manifest/archive read. `--fail-on-drift` returns nonzero for missing, unexpected, or mismatched metadata. `--fail-on-unsafe` defaults to true and returns nonzero for unsafe paths, duplicates, or malformed/over-limit archive data; pass `--fail-on-unsafe false` to collect a report with success status. Limits are 128 MiB compressed input, 512 MiB expanded payload, 100,000 tar entries, and 4 MiB manifest input.

Fixture archives are deterministic and can be checked with `--fail-on-drift`: the matching fixture exits zero and the drift fixture reports the absent generated source and unexpected file.
