# HTTP signature gateway core

This module verifies a narrow HTTP Message Signatures profile for webhook and service ingress. It supports only HMAC-SHA-256, `sha-256` Content-Digest, and at most 16 covered components. Components are lowercase header names or `@method`, `@authority`, `@path`, `content-digest`, and `content-type`; each covered value is emitted as one trimmed line, in the declared order, followed by a deterministic `@signature-params` line. The profile deliberately rejects unknown derived components, duplicate names, missing ordinary headers, and non-lowercase component identifiers.

The request body is consumed once and hashed as a stream. The verifier reads at most `MaxBodyBytes + 1` bytes to distinguish an exact-limit body from an oversized body; it never buffers the payload. The default limit is 1 MiB. The caller must provide a concurrent-safe `KeyResolver` and `ReplayCache` when serving concurrent requests. `MemoryReplayCache` is a compact process-local implementation; distributed deployments should supply shared atomic nonce storage. Nonces are scoped to key IDs and retained until their signature expiry.

`Params` carries key ID, algorithm, creation and expiry times, nonce, and the ordered covered component list. Keys shorter than 128 bits are rejected. `Verifier.Now` and `MaxClockSkew` control time validation. Errors are `*VerifyError` values with stable codes such as `expired`, `replay`, `body_too_large`, and `signature_mismatch`.

Run `go test ./...` and `go vet ./...`. The local harness accepts a JSON fixture and emits a structured outcome plus elapsed microseconds:

```sh
go run ./cmd/verify fixtures/valid.json
```

The fixture's `scenario` may be `valid`, `tampered`, `expired`, `replayed`, or `over-limit`. The harness applies the named fault deterministically while retaining the fixture's valid signature as its baseline.
