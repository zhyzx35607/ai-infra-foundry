// Command signing-server serves a local webhook endpoint and sends one signed
// request through the same HTTP verifier used by consumers.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"time"

	"http-message-signing"
)

func main() {
	secret := []byte("local-example-secret-32-bytes-long")
	keys, err := signing.NewKeyring(map[string][]byte{"local-v1": secret})
	if err != nil {
		log.Fatal(err)
	}
	verifier := &signing.Signer{Keys: keys, Nonces: signing.NewMemoryNonceStore(), MaxSkew: 5 * time.Minute}
	names := []string{"content-type", "x-event-type"}
	http.HandleFunc("/hooks/events", func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 1<<20))
		if err == nil {
			err = verifier.Verify(r, body, names)
		}
		w.Header().Set("Content-Type", "application/json")
		if err != nil {
			w.WriteHeader(http.StatusUnauthorized)
			_ = json.NewEncoder(w).Encode(map[string]any{"accepted": false, "failure_reason": err.Error()})
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"accepted": true, "failure_reason": ""})
	})
	server := &http.Server{Addr: "127.0.0.1:8080", Handler: http.DefaultServeMux, ReadHeaderTimeout: 3 * time.Second}
	done := make(chan error, 1)
	go func() { done <- server.ListenAndServe() }()
	time.Sleep(100 * time.Millisecond)
	body := []byte(`{"invoice_id":"inv_123","amount":4200}`)
	req, err := http.NewRequest(http.MethodPost, "http://127.0.0.1:8080/hooks/events?source=demo", bytes.NewReader(body))
	if err != nil {
		log.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Event-Type", "invoice.paid")
	if err := (&signing.Signer{KeyID: "local-v1", Secret: secret}).Sign(req, body, fmt.Sprintf("demo-%d", time.Now().UnixNano()), names); err != nil {
		log.Fatal(err)
	}
	response, err := http.DefaultClient.Do(req)
	if err != nil {
		log.Fatal(err)
	}
	defer response.Body.Close()
	_, _ = io.Copy(log.Writer(), response.Body)
	if err := server.Close(); err != nil {
		log.Fatal(err)
	}
	if err := <-done; err != nil && err != http.ErrServerClosed {
		log.Fatal(err)
	}
}
