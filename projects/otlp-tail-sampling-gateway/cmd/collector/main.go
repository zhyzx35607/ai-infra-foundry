// Command collector is a small local OTLP/HTTP JSON receiver for demos.
package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"net/http"
	"strings"
	"sync/atomic"
	"time"
)

type exportRequest struct {
	ResourceSpans []struct {
		ScopeSpans []struct {
			Spans []json.RawMessage `json:"spans"`
		} `json:"scopeSpans"`
	} `json:"resourceSpans"`
}

type counters struct {
	Requests uint64 `json:"requests"`
	Accepted uint64 `json:"accepted"`
	Failed   uint64 `json:"failed"`
	Spans    uint64 `json:"spans"`
}

func main() {
	addr := flag.String("listen", ":4319", "collector listen address")
	failEvery := flag.Uint64("fail-every", 0, "return HTTP 503 for every Nth export request (0 disables failures)")
	delay := flag.Duration("delay", 0, "delay each accepted export response")
	maxBody := flag.Int64("max-body-bytes", 16<<20, "maximum request body size")
	flag.Parse()
	if *maxBody <= 0 {
		log.Fatal("--max-body-bytes must be positive")
	}
	var requests, accepted, failed, spans atomic.Uint64
	mux := http.NewServeMux()
	mux.HandleFunc("/v1/traces", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			w.Header().Set("Allow", http.MethodPost)
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		mediaType := strings.ToLower(strings.TrimSpace(strings.Split(r.Header.Get("Content-Type"), ";")[0]))
		if mediaType != "application/json" {
			http.Error(w, "collector accepts application/json only", http.StatusUnsupportedMediaType)
			return
		}
		requests.Add(1)
		body, err := io.ReadAll(http.MaxBytesReader(w, r.Body, *maxBody))
		if err != nil {
			failed.Add(1)
			http.Error(w, "request body exceeds limit or cannot be read", http.StatusRequestEntityTooLarge)
			return
		}
		var payload exportRequest
		if err := json.Unmarshal(body, &payload); err != nil || len(payload.ResourceSpans) == 0 {
			failed.Add(1)
			http.Error(w, "invalid OTLP trace JSON", http.StatusBadRequest)
			return
		}
		var count uint64
		for _, resource := range payload.ResourceSpans {
			for _, scope := range resource.ScopeSpans {
				count += uint64(len(scope.Spans))
			}
		}
		if *failEvery > 0 && requests.Load()%*failEvery == 0 {
			failed.Add(1)
			http.Error(w, "intentional local collector failure", http.StatusServiceUnavailable)
			return
		}
		if *delay > 0 {
			timer := time.NewTimer(*delay)
			select {
			case <-timer.C:
			case <-r.Context().Done():
				if !timer.Stop() {
					select {
					case <-timer.C:
					default:
					}
				}
				failed.Add(1)
				return
			}
		}
		spans.Add(count)
		accepted.Add(1)
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, `{"partialSuccess":{}}`)
	})
	mux.HandleFunc("/stats", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(counters{Requests: requests.Load(), Accepted: accepted.Load(), Failed: failed.Load(), Spans: spans.Load()})
	})
	server := &http.Server{Addr: *addr, Handler: mux, ReadHeaderTimeout: 5 * time.Second}
	log.Printf("local OTLP/HTTP JSON collector listening on %s (fail_every=%d)", *addr, *failEvery)
	if err := server.ListenAndServe(); err != nil && err != http.ErrServerClosed {
		log.Fatal(fmt.Errorf("collector: %w", err))
	}
}
