// Command signing-demo signs and verifies a sample JSON request locally.
package main

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"time"

	"http-message-signing"
)

func main() {
	secret := []byte("local-example-secret-32-bytes-long")
	now := time.Now().UTC()
	keyring, err := signing.NewKeyring(map[string][]byte{"local-v1": secret})
	if err != nil {
		fail(err)
	}
	verifier := &signing.Signer{Keys: keyring, Nonces: signing.NewMemoryNonceStore(), MaxSkew: 5 * time.Minute}
	u, _ := url.Parse("http://localhost:8080/hooks/events?source=demo")
	req, _ := http.NewRequest(http.MethodPost, u.String(), nil)
	req.Host = u.Host
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Event-Type", "invoice.paid")
	body := []byte(`{"invoice_id":"inv_123","amount":4200}`)
	if err := (&signing.Signer{KeyID: "local-v1", Secret: secret}).Sign(req, body, "demo-"+fmt.Sprint(now.UnixNano()), []string{"content-type", "x-event-type"}); err != nil {
		fail(err)
	}
	if err := verifier.Verify(req, body, []string{"content-type", "x-event-type"}); err != nil {
		fail(err)
	}
	result := map[string]any{"accepted": true, "key_id": req.Header.Get(signing.HeaderKeyID), "timestamp": req.Header.Get(signing.HeaderTimestamp), "nonce": req.Header.Get(signing.HeaderNonce), "signature": req.Header.Get(signing.HeaderSignature), "canonical_headers": []string{"content-type", "x-event-type"}, "failure_reason": ""}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fail(err)
	}
}

func fail(err error) {
	_ = json.NewEncoder(os.Stderr).Encode(map[string]string{"accepted": "false", "failure_reason": err.Error()})
	os.Exit(1)
}
