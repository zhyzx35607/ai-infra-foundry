# Dependency Version Planner

An offline, bounded dependency resolver. It reads one JSON request from standard input and writes a deterministic JSON solution or diagnostic to standard output. It never accesses a network or package manager.

```json
{
  "registry": {
    "packages": {
      "app": [{"version":"1.0.0","dependencies":{"lib":">=1.0.0, <2.0.0"}}],
      "lib": [{"version":"1.4.0"},{"version":"1.0.0-rc.1"}]
    }
  },
  "roots": {"app":"=1.0.0"},
  "search_limit": 10000
}
```

Run with `cargo run --offline --manifest-path projects/dependency-version-planner/Cargo.toml < request.json`. Registry package names and version lists are JSON objects and arrays; dependencies and roots map package names to conjunctions of constraints. Constraints accept exact pins (`=1.2.3` or `1.2.3`), inclusive/exclusive bounds (`>=1.0.0, <2.0.0`), and `*`. Versions use three numeric components and optional SemVer prerelease identifiers.

Candidates are tried from newest to oldest with deterministic package traversal and depth-first backtracking. `search_limit` bounds candidate attempts. A solved result contains selected versions and the constraints and dependency paths that justify each selection. An unsatisfiable result identifies the package with no viable version, its contributing ranges and paths, and registry versions considered. Search exhaustion returns `limit_reached`.
