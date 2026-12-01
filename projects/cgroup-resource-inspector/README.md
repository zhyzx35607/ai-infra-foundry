# cgroup-resource-inspector

Read-only Linux cgroup v2 inspector. It resolves the current process cgroup from `proc/self/cgroup` below `-root`, reads each existing ancestor under `sys/fs/cgroup`, and emits version 1 JSON. Run `go run ./cmd/cgroup-resource-inspector -root /path/to/fixture`. `-cgroup` can supply proc cgroup contents directly.

Missing or malformed individual kernel files do not prevent inspection. Values available at each scope are included, and the leaf scope reports the minimum finite CPU capacity and memory maximum inherited across ancestors. Unbounded CPU quotas and `memory.max=max` are represented as JSON null.
