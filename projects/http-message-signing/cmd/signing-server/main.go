// Command signing-server demonstrates a local webhook consumer and signed sender.
package main

import (
	"bytes"
	"encoding/json"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"time"

	signing "github.com/zhyzx35607/ai-infra-foundry/projects/http-message-signing"
)

func main() {
	secret := []byte("local-example-secret-32-bytes-long")
	keys := signing.StaticKeyring{"local-v1": secret}
	verifier := &signing.Signer{Keys: keys, Nonces: signing.NewMemoryNonceStore(), MaxSkew: 5 * time.Minute}
	names := []string{"content-type", "x-event-type"}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := signing.ReadBody(r, 1<<20)
		if err == nil {
			err = verifier.Verify(r, body, names)
		}
		w.Header().Set("Content-Type", "application/json")
		if err != nil {
			w.WriteHeader(http.StatusUnauthorized)
			_ = json.NewEncoder(w).Encode(map[string]any{"accepted": false, "failure_reason": failureReason(err)})
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"accepted": true, "failure_reason": ""})
	}))
	defer server.Close()
	body := []byte(`{"invoice_id":"inv_123","amount":4200}`)
	req, err := http.NewRequest(http.MethodPost, server.URL+"/hooks/events?source=demo", bytes.NewReader(body))
	if err != nil {
		log.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Event-Type", "invoice.paid")
	nonce := "demo-" + time.Now().UTC().Format("20060102T150405.000000000")
	err = (&signing.Signer{}).Sign(req, body, signing.Key{ID: "local-v1", Secret: secret}, signing.SignOptions{Nonce: nonce, SignedHeaders: names})
	if err != nil {
		log.Fatal(err)
	}
	response, err := http.DefaultClient.Do(req)
	if err != nil {
		log.Fatal(err)
	}
	defer response.Body.Close()
	_, _ = io.Copy(log.Writer(), response.Body)
}
func failureReason(err error) string {
	if f, ok := err.(*signing.Failure); ok {
		return f.Reason
	}
	return "verification_error"
}
