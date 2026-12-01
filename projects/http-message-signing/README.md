# HTTP Message Signing

A dependency-free Go library for interoperable HTTP request authentication with HMAC-SHA256, key identifiers, bounded timestamp skew, and replay rejection.

## Wire format

The signer sets `X-Request-Key-Id`, `X-Request-Timestamp` (Unix seconds), `X-Request-Nonce`, and `X-Request-Signature`. The signature is unpadded base64url of HMAC-SHA256 over UTF-8 canonical bytes:

```text
http-request-signature-v1\n
UPPERCASE-METHOD\n
lowercase-authority\n
escaped-origin-form-path-and-raw-query\n
lowercase-header-name:normalized-values\n  (selected headers, sorted by name)
timestamp:<unix-seconds>\n
nonce:<token>\n
content-sha256:<lowercase-hex-sha256-of-exact-body-bytes>\n
```

Header values are trimmed and runs of whitespace collapse to one ASCII space. Repeated values retain their received order and join with commas. Authority is lowercased. The selected header set must be agreed by signer and verifier. Include any application headers whose values affect request interpretation. The request target must remain origin-form and preserve the escaped path and raw query exactly. The body passed to both APIs must be the exact transmitted bytes.

## Use

```go
keys, _ := signing.NewKeyring(map[string][]byte{"service-2026-01": secret})
verifier := &signing.Signer{
    Keys: keys,
    Nonces: signing.NewMemoryNonceStore(),
    MaxSkew: 5 * time.Minute,
}

// Sender
err := (&signing.Signer{KeyID: "service-2026-01", Secret: secret}).Sign(
    request, body, nonce, []string{"content-type", "x-tenant"},
)

// Receiver after reading the body
err = verifier.Verify(request, body, []string{"content-type", "x-tenant"})
```

Keep old key IDs available in the keyring during rotation overlap. `StaticKeyring.Rotate` adds keys without invalidating the old IDs. Nonce consumption is atomic per key ID and nonce. The memory store is suitable for one process. Deployments with multiple verifier instances need a shared `NonceStore` implementation with atomic insert-if-absent and expiry semantics. Verification errors are exported sentinels (`ErrUnknownKey`, `ErrTimestamp`, `ErrInvalidMAC`, `ErrReplay`, and `ErrNonceStore`) for structured handling.

## Examples and checks

```sh
go run ./cmd/signing-demo
go run ./cmd/signing-server
go test -race ./...
go vet ./...
```

`signing-server` starts a local webhook listener, sends one signed request to it, prints the structured acceptance result, then shuts down. The examples use development-only embedded keys.
