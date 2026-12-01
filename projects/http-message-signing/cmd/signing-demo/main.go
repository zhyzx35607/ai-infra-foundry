package main

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"time"

	signing "github.com/zhyzx35607/ai-infra-foundry/projects/http-message-signing"
)

func main() {
	secret := []byte("local-example-secret-change-me")
	keys := signing.StaticKeyring{"demo-2026": secret}
	verifier := &signing.Signer{Keys: keys, Nonces: signing.NewMemoryNonceStore(), MaxSkew: 2 * time.Minute}
	request := httptest.NewRequest(http.MethodPost, "http://localhost:8080/hooks/events?source=demo", nil)
	request.Header.Set("Content-Type", "application/json")
	body := []byte(`{"event":"build.completed"}`)
	err := (&signing.Signer{}).Sign(request, body, signing.Key{ID: "demo-2026", Secret: secret}, signing.SignOptions{Nonce: "demo-nonce-1", SignedHeaders: []string{"content-type"}})
	if err == nil {
		err = verifier.Verify(request, body, []string{"content-type"})
	}
	result := map[string]any{"verified": err == nil}
	if err != nil {
		result["reason"] = reason(err)
		result["error"] = err.Error()
	}
	_ = json.NewEncoder(os.Stdout).Encode(result)
	if err != nil {
		os.Exit(1)
	}
	fmt.Fprintln(os.Stderr, "Signed local example request verified")
}
func reason(err error) string {
	if f, ok := err.(*signing.Failure); ok {
		return f.Reason
	}
	return "verification_error"
}
