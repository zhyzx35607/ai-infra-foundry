# HTTP message signing

A standalone Go package for deterministic HMAC-SHA256 request authentication with key IDs, bounded timestamp skew, and atomic in-memory nonce replay detection. The module has no third-party dependencies.

## Canonical request format

Canonical bytes are UTF-8 text with LF separators and a final LF:

```text
http-message-signature-v1
<METHOD uppercase>
<AUTHORITY lowercase>
<origin-form path and raw query>
<signed headers, sorted as lowercase-name:value lines>
<SHA-256 body digest as lowercase hex>
```

Header values have leading and trailing whitespace removed and internal whitespace runs collapsed to one ASCII space. Multiple values for a signed header are joined with commas in received order. Every signed header must be present. Select signed headers explicitly on both signing and verification. Authority comes from the request URL host, or `Request.Host` when absent. Path preserves escaped path and raw query ordering.

The request carries `X-Signature-Key-Id`, `X-Signature-Timestamp` (Unix seconds), `X-Signature-Nonce`, and `X-Signature` (unpadded base64url HMAC). `Failure.Reason` contains machine-readable verifier reasons such as `unknown_key`, `timestamp_out_of_window`, `bad_signature`, and `replay`.

## Run

```sh
go test ./...
go vet ./...
go run ./cmd/signing-demo
go run ./cmd/signing-server
```

The demo signs and verifies in-process. The server example starts a local HTTP endpoint, sends one signed webhook request, and prints the JSON result.
