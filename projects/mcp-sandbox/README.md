# MCP Sandbox

A small Go JSON-RPC 2.0 proxy for MCP tool servers. The HTTP endpoint accepts one JSON-RPC request per POST and routes namespaced tool calls to configured backends. Clients can request a server-sent event response with `Accept: text/event-stream`; the JSON-RPC response is sent as a `message` event. A GET with the same Accept header opens an SSE stream and sends keepalive comments until the client disconnects. Each backend uses `prefix` (default: `<name>.`) to map public tool names to upstream names.

## Configuration

```yaml
listen: 127.0.0.1:8080
timeout: 30s
max_output_bytes: 4194304
backends:
  - name: files
    url: http://127.0.0.1:9001/mcp
policy:
  default_allow: false
  rules:
    - tool: files.read_*
      allow: true
      arguments:
        $.path: ["/workspace/*"]
      rate_limit: 60
      approval: false
  redact:
    - 'Bearer [A-Za-z0-9._~-]+'
```

Rules are evaluated in order; the first matching tool glob decides. Argument paths use dot-separated object keys and argument globs use Go `path.Match`. Rate limits are per tool per process, with one-minute windows. Approval rules produce a SHA-256 digest over the tool and arguments; embedders can set `Hub.Approval` to connect that digest to a human approval workflow. Standalone CLI operation denies such calls unless an approval provider is embedded.

## Commands

- `go run ./cmd/mcp-sandbox validate-policy -config mcp-sandbox.yaml`
- `go run ./cmd/mcp-sandbox serve -config mcp-sandbox.yaml`
- `go run ./cmd/mcp-sandbox audit-replay -file audit.jsonl` (use `-file -` for stdin)

The server emits structured JSONL audit events to stderr. It enforces request and response size limits and a request timeout. Run `go test ./...` and `go vet ./...` to verify.
